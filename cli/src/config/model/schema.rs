//! The JSON Schema of each configuration file family, generated from the model's types: each key's doc comment is its
//! description, the meaning an agent or a person reads. Types read by a custom deserializer (durations, names checked
//! against a list, per-device values) describe themselves here with [`described!`]; everything else derives
//! `schemars::JsonSchema` next to its `Deserialize`.
//!
//! Where a key may be set (`Rule`, `Table::rule`) isn't part of a type, so [`family`] adds it to the generated schema
//! as `x-piton-levels` and `x-piton-files`.

use serde_json::{Value, json};

/// A type whose schema is written by hand: its name, and the schema as JSON (`schemars::json_schema!`'s object form).
macro_rules! described {
    ($ty:ty, $name:literal, $schema:tt) => {
        impl schemars::JsonSchema for $ty {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                $name.into()
            }
            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!($schema)
            }
        }
    };
}
pub(crate) use described;

/// The files a configuration family covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `config.toml` and `config.local.toml`, at every level: the global tier, parent folders, a repository.
    Project,
    /// The global tier's `config.host.toml` and `config.host.local.toml`.
    Host,
    /// The global tier's `config.client.toml`.
    Client,
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Project, Family::Host, Family::Client];

    pub fn name(self) -> &'static str {
        match self {
            Family::Project => "project",
            Family::Host => "host",
            Family::Client => "client",
        }
    }

    pub fn of(name: &str) -> Option<Family> {
        Family::ALL.into_iter().find(|family| family.name() == name)
    }
}

fn generator() -> schemars::SchemaGenerator {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_deserialize()
        .into_generator()
}

/// The whole schema of `family`, with every subschema inlined under its key so a path into it reads as the file does.
pub fn family(family: Family) -> Value {
    let mut generator = generator();
    let schema = match family {
        Family::Project => project(&mut generator),
        Family::Host => generator.root_schema_for::<super::host::HostFile>().to_value(),
        Family::Client => generator.root_schema_for::<super::client::ClientFile>().to_value(),
    };
    let definitions = generator.definitions().clone();
    let mut schema = without_null(inline(schema, &definitions, 0));
    match family {
        // The tables inside others and the keys' placement, on the inlined schema so each key's path exists.
        Family::Project => {
            nest(&mut schema);
            for (key, rule) in super::tables::RULED_KEYS {
                annotate(&mut schema, key, rule);
            }
        }
        Family::Host | Family::Client => {}
    }
    if let Value::Object(map) = &mut schema {
        map.remove("$defs");
        map.insert("$schema".into(), json!("https://json-schema.org/draft/2020-12/schema"));
        map.insert("title".into(), json!(title(family)));
    }
    schema
}

fn title(family: Family) -> &'static str {
    match family {
        Family::Project => "config.toml and config.local.toml (global tier, parent folders, repository .piton/)",
        Family::Host => "config.host.toml and config.host.local.toml (global tier)",
        Family::Client => "config.client.toml (global tier)",
    }
}

/// Moves each table inside another from its dotted property (`workflows.branches`) into the table that holds it.
fn nest(schema: &mut Value) {
    for table in super::tables::Table::ALL {
        let Some((name, above)) = table.path().split_last().map(|(name, above)| (*name, above.to_vec())) else {
            continue;
        };
        if above.is_empty() {
            continue;
        }
        let own = schema
            .pointer_mut("/properties")
            .and_then(Value::as_object_mut)
            .and_then(|properties| properties.remove(table.name()));
        let holder = above
            .iter()
            .try_fold(&mut *schema, |node, part| {
                node.pointer_mut(&format!("/properties/{part}"))
            })
            .and_then(|node| node.pointer_mut("/properties"))
            .and_then(Value::as_object_mut);
        if let (Some(own), Some(holder)) = (own, holder) {
            holder.insert(name.into(), own);
        }
    }
}

/// `config.toml`: one property per table, each with its placement; a table inside another by its dotted name (`nest`).
fn project(generator: &mut schemars::SchemaGenerator) -> Value {
    use super::tables::{Levels, Table};
    let mut properties = serde_json::Map::new();
    for table in Table::ALL {
        let mut schema = table_schema(table, generator).to_value();
        if let (Value::Object(map), Some(rule)) = (&mut schema, table.rule()) {
            map.insert(
                "x-piton-levels".into(),
                json!(match rule.levels {
                    Levels::Any => "any",
                    Levels::Project => "project",
                }),
            );
        }
        properties.insert(table.name().into(), schema);
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
    })
}

fn table_schema(table: super::tables::Table, generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    use super::tables::{
        BranchesTable, ChatsTable, ForgeTable, ModelsTable, ProjectAppsTable, RulesTable, SandboxTable, SessionsTable,
        ShippingTable, SyncTable, Table, ToolsTable, TrackerTable, TrustTable, WebSearchTable, WorkersTable,
        WorkflowsTable,
    };
    match table {
        Table::Sandbox => generator.subschema_for::<SandboxTable>(),
        Table::Workers => generator.subschema_for::<WorkersTable>(),
        Table::Tools => generator.subschema_for::<ToolsTable>(),
        Table::Branches => generator.subschema_for::<BranchesTable>(),
        Table::Tracker => generator.subschema_for::<TrackerTable>(),
        Table::Forge => generator.subschema_for::<ForgeTable>(),
        Table::WebSearch => generator.subschema_for::<WebSearchTable>(),
        Table::Trust => generator.subschema_for::<TrustTable>(),
        Table::Rules => generator.subschema_for::<RulesTable>(),
        Table::Workflows => generator.subschema_for::<WorkflowsTable>(),
        Table::Models => generator.subschema_for::<ModelsTable>(),
        Table::Sessions => generator.subschema_for::<SessionsTable>(),
        Table::Chats => generator.subschema_for::<ChatsTable>(),
        Table::Apps => generator.subschema_for::<ProjectAppsTable>(),
        Table::Shipping => generator.subschema_for::<ShippingTable>(),
        Table::Sync => generator.subschema_for::<SyncTable>(),
    }
}

/// Marks the key at the dotted `key` (from the top of the file) with where it may be set.
fn annotate(schema: &mut Value, key: &str, rule: super::tables::Rule) {
    use super::tables::{Files, Levels};
    let mut node = schema;
    for part in key.split('.') {
        match node.pointer_mut(&format!("/properties/{part}")) {
            Some(next) => node = next,
            None => return,
        }
    }
    if let Value::Object(map) = node {
        map.insert(
            "x-piton-levels".into(),
            json!(match rule.levels {
                Levels::Any => "any",
                Levels::Project => "project",
            }),
        );
        map.insert(
            "x-piton-files".into(),
            json!(match rule.files {
                Files::Either => "either",
                Files::Local => "local",
                Files::UsersOwn | Files::KnownUsersOwn => "users-own",
            }),
        );
    }
}

/// `schema` with every `$ref` to a definition replaced by the definition, its own description kept when it has one.
/// The model has no recursive types; `depth` guards against one added later.
fn inline(schema: Value, definitions: &serde_json::Map<String, Value>, depth: usize) -> Value {
    match schema {
        Value::Object(mut map) => {
            if let Some(Value::String(reference)) = map.get("$ref")
                && depth < 32
                && let Some(target) = reference
                    .strip_prefix("#/$defs/")
                    .and_then(|name| definitions.get(name))
            {
                let mut target = inline(target.clone(), definitions, depth + 1);
                map.remove("$ref");
                if let Value::Object(target_map) = &mut target {
                    // The referring key's own description and annotations win over the type's.
                    for (key, value) in map {
                        target_map.insert(key, inline(value, definitions, depth + 1));
                    }
                }
                return target;
            }
            Value::Object(
                map.into_iter()
                    .map(|(key, value)| (key, inline(value, definitions, depth)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| inline(item, definitions, depth)).collect()),
        other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => other,
    }
}

/// `schema` without JSON's `null`: TOML has none, so an optional key is one that's absent. `{"anyOf": [T, null]}`
/// becomes `T` (keeping the outer description), and `"type": ["string", "null"]` becomes `"type": "string"`.
fn without_null(schema: Value) -> Value {
    let is_null = |v: &Value| v.get("type") == Some(&json!("null"));
    match schema {
        Value::Object(mut map) => {
            if map.get("default") == Some(&Value::Null) {
                map.remove("default");
            }
            if let Some(Value::Array(types)) = map.get("type")
                && types.iter().any(|t| t == "null")
            {
                let kept: Vec<Value> = types.iter().filter(|t| *t != "null").cloned().collect();
                let kept = match kept.as_slice() {
                    [one] => one.clone(),
                    _ => Value::Array(kept),
                };
                map.insert("type".into(), kept);
            }
            if let Some(Value::Array(options)) = map.get("anyOf")
                && options.iter().any(is_null)
            {
                let kept: Vec<Value> = options.iter().filter(|o| !is_null(o)).cloned().collect();
                if let [one] = kept.as_slice()
                    && let Value::Object(inner) = one.clone()
                {
                    map.remove("anyOf");
                    for (key, value) in inner {
                        // The key's own description wins over its type's.
                        map.entry(key).or_insert(value);
                    }
                } else {
                    map.insert("anyOf".into(), Value::Array(kept));
                }
            }
            Value::Object(map.into_iter().map(|(k, v)| (k, without_null(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(without_null).collect()),
        other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => other,
    }
}

/// How deep an outline lists keys below the one it's for; deeper tables show only how many keys they have.
const OUTLINE_DEPTH: usize = 2;

/// A compact view of `node` (a family's schema or a key's subschema) for an agent to find its way: each key's short type
/// and the first sentence of its meaning, two levels deep. The full JSON Schema of any key is one `at` away; the outline
/// costs a small fraction of it.
pub fn outline(node: &Value) -> Value {
    outline_at(node, 0)
}

fn outline_at(node: &Value, depth: usize) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("type".into(), json!(kind(node)));
    if let Some(summary) = node.get("description").and_then(Value::as_str).map(first_sentence) {
        out.insert("summary".into(), json!(summary));
    }
    for annotation in ["x-piton-levels", "x-piton-files"] {
        if let Some(value) = node.get(annotation) {
            out.insert(annotation.into(), value.clone());
        }
    }
    if let Some(Value::Object(properties)) = table_properties(node) {
        match depth < OUTLINE_DEPTH {
            true => {
                let keys: serde_json::Map<String, Value> = properties
                    .iter()
                    .map(|(name, child)| (name.clone(), outline_at(child, depth + 1)))
                    .collect();
                out.insert("keys".into(), Value::Object(keys));
            }
            false => {
                out.insert("key_count".into(), json!(properties.len()));
            }
        }
    }
    Value::Object(out)
}

/// The properties of a table, looking through a choice of shapes (the first option that's a table).
fn table_properties(node: &Value) -> Option<&Value> {
    if let Some(properties) = node.get("properties") {
        return Some(properties);
    }
    ["anyOf", "oneOf", "allOf"]
        .iter()
        .find_map(|keyword| match node.get(*keyword) {
            Some(Value::Array(options)) => options.iter().find_map(table_properties),
            _ => None,
        })
}

/// A short type: `string`, `"a" | "b"`, `table`, `map of string`, `list of table`, and a choice joined by ` | `.
fn kind(node: &Value) -> String {
    if let Some(Value::Array(values)) = node.get("enum") {
        return match values.len() {
            0..=8 => values.iter().map(Value::to_string).collect::<Vec<_>>().join(" | "),
            n => format!("one of {n} names"),
        };
    }
    if let Some(value) = node.get("const") {
        return value.to_string();
    }
    if node.get("properties").is_some() {
        return "table".into();
    }
    if let Some(values) = map_values(node) {
        return format!("map of {}", kind(values));
    }
    if let Some(items) = node.get("items") {
        return format!("list of {}", kind(items));
    }
    for keyword in ["anyOf", "oneOf"] {
        if let Some(Value::Array(options)) = node.get(keyword) {
            let mut kinds: Vec<String> = Vec::new();
            for option in options {
                let k = kind(option);
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            return kinds.join(" | ");
        }
    }
    match node.get("type") {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" | "),
        Some(_) | None => "any".into(),
    }
}

/// A map's value schema: `additionalProperties`, or the one `patternProperties` entry (keys a pattern checks, such as
/// paths).
fn map_values(node: &Value) -> Option<&Value> {
    if let Some(values) = node.get("additionalProperties").filter(|v| v.is_object()) {
        return Some(values);
    }
    match node.get("patternProperties") {
        Some(Value::Object(patterns)) if patterns.len() == 1 => patterns.values().next(),
        Some(_) | None => None,
    }
}

/// The first sentence of a description, on one line.
fn first_sentence(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = line
        .char_indices()
        .find(|(i, c)| *c == '.' && line[i + 1..].starts_with(' ') && !line[..*i].ends_with("e.g"))
        .map_or(line.len(), |(i, _)| i + 1);
    line[..end].to_string()
}

/// Whether `node` is a table (or a choice of shapes with a table among them): what an outline is for.
pub fn is_table(node: &Value) -> bool {
    table_properties(node).is_some()
}

/// The subschema at the dotted `key` (map keys are `additionalProperties`), or `None` when the schema has no such key.
pub fn at<'a>(schema: &'a Value, key: &crate::config::KeyPath) -> Option<&'a Value> {
    let mut node = schema;
    for part in key.parts() {
        node = step(node, part)?;
    }
    Some(node)
}

fn step<'a>(node: &'a Value, part: &str) -> Option<&'a Value> {
    if let Some(next) = node.get("properties").and_then(|p| p.get(part)) {
        return Some(next);
    }
    if let Some(next) = map_values(node) {
        return Some(next);
    }
    // A key that's one of several shapes (a provider's table, a value or its device sections): the first that has it.
    for keyword in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(options)) = node.get(keyword)
            && let Some(next) = options.iter().find_map(|option| step(option, part))
        {
            return Some(next);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key of every family, as a dotted path, with whether it has a description. Map keys (`additionalProperties`)
    /// read as `*`.
    fn keys(schema: &Value, at: String, out: &mut Vec<(String, bool)>) {
        let described = |node: &Value| node.get("description").is_some();
        if let Some(Value::Object(properties)) = schema.get("properties") {
            for (name, node) in properties {
                let path = if at.is_empty() {
                    name.clone()
                } else {
                    format!("{at}.{name}")
                };
                out.push((path.clone(), described(node)));
                keys(node, path, out);
            }
        }
        if let Some(node) = map_values(schema) {
            keys(node, format!("{at}.*"), out);
        }
        if let Some(node) = schema.get("items") {
            keys(node, format!("{at}[]"), out);
        }
        for keyword in ["anyOf", "oneOf", "allOf"] {
            if let Some(Value::Array(options)) = schema.get(keyword) {
                for option in options {
                    keys(option, at.clone(), out);
                }
            }
        }
    }

    /// Each key says what it means: a key added without a doc comment fails here.
    #[test]
    fn every_key_is_described() {
        let mut missing = Vec::new();
        for family in Family::ALL {
            let mut all = Vec::new();
            keys(&super::family(family), String::new(), &mut all);
            assert!(all.len() > 10, "{}: {all:?}", family.name());
            missing.extend(
                all.into_iter()
                    .filter(|(_, described)| !described)
                    .map(|(key, _)| format!("{}: {key}", family.name())),
            );
        }
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "{} keys have no description:\n{}",
            missing.len(),
            missing.join("\n")
        );
    }
}
