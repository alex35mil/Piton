//! A session's flag: the user's own mark for "come back to this", with an optional note saying why. It stays until they
//! clear it, whatever happens in the session, and the agent never sees it. Its kind is one of Piton's defaults or one the
//! user added (`[sessions.flags]` in the host file), each with a name and a color; the user may change or remove any of
//! them. A session keeps its kind's key ([`KeptFlag`], `state/flags.rs`); its name and color are read from the kinds each
//! time ([`FlagKinds::shown`]), so renaming or recoloring a kind shows on every session that has it, and one whose kind is
//! gone keeps its key and its note, and shows neither name nor color.

use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::config::Choice;

/// A kind of flag's key: its name in the file, in a session's flag, and in a shortcut's action
/// (`app.flag_session_as.on_hold`). It never changes when the kind is renamed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct FlagKey(String);

impl FlagKey {
    /// The longest one.
    const MAX: usize = 48;
    /// What one is, for the schemas.
    pub const PATTERN: &'static str = "[a-z0-9][a-z0-9_-]*";

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A new kind's key, from its name: `On Hold` is `on_hold`; `on_hold_2` when `taken`.
    pub fn named(name: &str, taken: impl Fn(&FlagKey) -> bool) -> Self {
        let slug = crate::project::name::slug(name);
        let base = slug.as_ref().map_or("flag", |slug| slug.as_str()).replace('-', "_");
        let free = |key: &FlagKey| !DEFAULTS.iter().any(|default| default.key == key.as_str()) && !taken(key);
        let first = FlagKey(base.clone());
        if free(&first) {
            return first;
        }
        (2u32..)
            .map(|n| {
                let suffix = format!("_{n}");
                // A slug is ASCII, so it's cut anywhere.
                let room = base.len().min(Self::MAX - suffix.len());
                FlagKey(format!("{}{suffix}", &base[..room]))
            })
            .find(free)
            .expect("an unbounded range has a free key")
    }
}

impl TryFrom<String> for FlagKey {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        let bytes = text.as_bytes();
        match bytes.first().copied().is_some_and(plain)
            && bytes.len() <= Self::MAX
            && bytes.iter().all(|&c| plain(c) || matches!(c, b'_' | b'-'))
        {
            true => Ok(FlagKey(text)),
            false => Err(format!(
                "{text:?} isn't a flag's key: up to {} lowercase letters, digits, `_`, and `-`, like on_hold",
                Self::MAX
            )),
        }
    }
}

impl<'de> Deserialize<'de> for FlagKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        FlagKey::try_from(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for FlagKey {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "FlagKey".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": format!("^{}$", Self::PATTERN),
            "maxLength": Self::MAX,
            "description": "A flag's key: lowercase letters, digits, `_`, and `-`."
        })
    }
}

impl fmt::Display for FlagKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A flag's color, from the theme's set: the token `flag.<name>.color`, which each palette keeps readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlagColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl FlagColor {
    /// Each as Settings offers it.
    pub const CHOICES: [Choice; 7] = Choice::plain_all(["red", "orange", "yellow", "green", "blue", "purple", "gray"]);
}

/// Where Switch Session lists the sessions with a flag, after the unread ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlagPriority {
    /// Before every other one.
    High,
    /// Where they'd be without a flag.
    #[default]
    Normal,
    /// After every other one.
    Low,
}

impl FlagPriority {
    /// Each as Settings offers it.
    pub const CHOICES: [Choice; 3] = Choice::plain_all(["high", "normal", "low"]);
}

/// A kind of flag, as the file writes it: `blocked = { name = "Blocked by Someone", short = "Blocked", color = "red" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlagKind {
    /// What the apps call it: `On Hold`.
    pub name: String,
    /// What lists call it, where there's little room: `Hold`. Without it, they use the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    /// Its color: `red`, `orange`, `yellow`, `green`, `blue`, `purple`, or `gray`, as the theme draws it.
    pub color: FlagColor,
    /// Where Switch Session lists the sessions with it: `high`, before every other but the unread; `normal`, where they'd
    /// be without it; or `low`, after every other. Default: a default flag's own, else `normal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<FlagPriority>,
}

impl FlagKind {
    /// The longest name.
    const MAX_NAME: usize = 40;
    /// The longest short name.
    const MAX_SHORT: usize = 16;

    /// Why it can't be used, if it can't.
    pub fn check(&self) -> Result<(), String> {
        let shown = |text: &str, max: usize| {
            text.trim() == text && !text.is_empty() && text.chars().count() <= max && !text.contains(char::is_control)
        };
        if !shown(&self.name, Self::MAX_NAME) {
            return Err(format!(
                "a flag's name is 1 to {} characters on one line",
                Self::MAX_NAME
            ));
        }
        match self.short.as_deref().is_none_or(|short| shown(short, Self::MAX_SHORT)) {
            true => Ok(()),
            false => Err(format!(
                "a flag's short name is 1 to {} characters on one line",
                Self::MAX_SHORT
            )),
        }
    }
}

/// An entry of `[sessions.flags]`: a kind the user adds or changes, or `false` for one there isn't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagSetting {
    Kind(FlagKind),
    Off,
}

impl FlagSetting {
    pub fn check(&self) -> Result<(), String> {
        match self {
            FlagSetting::Kind(kind) => kind.check(),
            FlagSetting::Off => Ok(()),
        }
    }
}

impl Serialize for FlagSetting {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            FlagSetting::Kind(kind) => kind.serialize(serializer),
            FlagSetting::Off => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for FlagSetting {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = FlagSetting;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a flag's name and color, or false to remove it")
            }

            fn visit_bool<E: serde::de::Error>(self, on: bool) -> Result<FlagSetting, E> {
                match on {
                    false => Ok(FlagSetting::Off),
                    true => Err(E::custom(
                        "true isn't a flag: give its name and color, or false to remove it",
                    )),
                }
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<FlagSetting, A::Error> {
                FlagKind::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(FlagSetting::Kind)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl schemars::JsonSchema for FlagSetting {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "FlagSetting".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let kind = generator.subschema_for::<FlagKind>();
        schemars::json_schema!({
            "description": "A flag, or `false` to remove one.",
            "anyOf": [kind, { "const": false, "description": "Removes the flag." }]
        })
    }
}

/// A kind there is until the user changes or removes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DefaultKind {
    pub key: &'static str,
    pub name: &'static str,
    pub color: FlagColor,
    pub priority: FlagPriority,
}

/// The kinds to start with, each named for what the session needs of the user, the most pressing first: their answer, a
/// look at what's done, an eye on what's in use, or nothing until something else happens.
pub const DEFAULTS: [DefaultKind; 4] = [
    DefaultKind {
        key: "needs_decision",
        name: "Needs Decision",
        color: FlagColor::Orange,
        priority: FlagPriority::High,
    },
    DefaultKind {
        key: "needs_review",
        name: "Needs Review",
        color: FlagColor::Purple,
        priority: FlagPriority::High,
    },
    DefaultKind {
        key: "monitoring",
        name: "Monitoring",
        color: FlagColor::Blue,
        priority: FlagPriority::Normal,
    },
    DefaultKind {
        key: "on_hold",
        name: "On Hold",
        color: FlagColor::Gray,
        priority: FlagPriority::Low,
    },
];

impl DefaultKind {
    fn kind(&self) -> FlagKind {
        FlagKind {
            name: self.name.into(),
            short: None,
            color: self.color,
            priority: Some(self.priority),
        }
    }
}

/// Every kind of flag there is: the defaults, each as the file changes it, then the user's in the file's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagKinds {
    kinds: IndexMap<FlagKey, FlagKind>,
}

/// A kind as the apps offer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferedKind {
    pub key: FlagKey,
    #[serde(flatten)]
    pub kind: FlagKind,
}

impl Default for FlagKinds {
    fn default() -> Self {
        Self::new(IndexMap::new())
    }
}

impl FlagKinds {
    /// The entries as the file has them. Refuses a name that can't be shown.
    pub fn check(settings: &IndexMap<FlagKey, FlagSetting>) -> Result<(), String> {
        settings.iter().try_for_each(|(key, setting)| {
            setting
                .check()
                .map_err(|reason| format!("sessions.flags.{key}: {reason}"))
        })
    }

    pub fn new(settings: IndexMap<FlagKey, FlagSetting>) -> Self {
        let mut kinds: IndexMap<FlagKey, FlagKind> = DEFAULTS
            .iter()
            .map(|default| (FlagKey(default.key.into()), default.kind()))
            .collect();
        for (key, setting) in settings {
            match setting {
                // A default keeps its place, and its priority unless the file gives another.
                FlagSetting::Kind(mut kind) => {
                    let own = kinds.get(&key).and_then(|default| default.priority);
                    kind.priority = kind.priority.or(own).or(Some(FlagPriority::default()));
                    kinds.insert(key, kind);
                }
                FlagSetting::Off => {
                    kinds.shift_remove(&key);
                }
            }
        }
        Self { kinds }
    }

    /// These kinds in the user's order: the ones `order` names first, then the rest as they were. A name no kind has says
    /// nothing: its kind was removed.
    pub fn ordered(mut self, order: &[FlagKey]) -> Self {
        let place = |key: &FlagKey| order.iter().position(|named| named == key).unwrap_or(order.len());
        self.kinds.sort_by(|a, _, b, _| place(a).cmp(&place(b)));
        self
    }

    /// Every kind's key, in order.
    pub fn order(&self) -> Vec<&FlagKey> {
        self.kinds.keys().collect()
    }

    /// Every kind, in order.
    pub fn offered(&self) -> Vec<OfferedKind> {
        self.kinds
            .iter()
            .map(|(key, kind)| OfferedKind {
                key: key.clone(),
                kind: kind.clone(),
            })
            .collect()
    }

    /// Whether there's a kind of this key.
    pub fn has(&self, key: &FlagKey) -> bool {
        self.kinds.contains_key(key)
    }

    /// `flag` as the apps show it.
    pub fn shown(&self, flag: KeptFlag) -> ShownFlag {
        ShownFlag {
            kind: self.kinds.get(&flag.kind).cloned(),
            key: flag.kind,
            note: flag.note,
        }
    }
}

/// What a flag says about its session: one line or a few.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Note(String);

/// Why a note is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("a flag's note is at most {} characters, not {length}", Note::MAX)]
pub struct NoteTooLong {
    length: usize,
}

impl Note {
    /// The longest one, in characters.
    pub const MAX: usize = 500;

    /// `text` without the space around it and at its lines' ends; `None` when nothing is left.
    pub fn of(text: &str) -> Result<Option<Self>, NoteTooLong> {
        let lines: Vec<String> = text
            .lines()
            .map(|line| line.replace(char::is_control, " ").trim_end().to_string())
            .collect();
        let note = lines.join("\n").trim().to_string();
        match note.chars().count() {
            0 => Ok(None),
            length if length > Self::MAX => Err(NoteTooLong { length }),
            _ => Ok(Some(Note(note))),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A flag as its session keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptFlag {
    pub kind: FlagKey,
    pub note: Option<Note>,
}

/// A flag as the apps show it, its kind as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownFlag {
    pub key: FlagKey,
    /// None once it's gone from the kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FlagKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Note>,
}

impl fmt::Display for ShownFlag {
    /// On one line, for a question or a terminal: `On Hold: waiting for the review`, or the name alone.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.as_ref().map_or("Removed flag", |kind| &kind.name))?;
        match &self.note {
            Some(note) => write!(
                f,
                ": {}",
                note.as_str().split_whitespace().collect::<Vec<_>>().join(" ")
            ),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> FlagKey {
        FlagKey::try_from(text.to_string()).unwrap()
    }

    fn kind(name: &str, color: FlagColor) -> FlagKind {
        FlagKind {
            name: name.into(),
            short: None,
            color,
            priority: None,
        }
    }

    fn kinds(file: &str) -> FlagKinds {
        FlagKinds::new(toml::from_str(file).unwrap())
    }

    /// A session's flag follows its kind: renamed and recolored with it; once the kind is gone, its key and note stay, so
    /// a kind that comes back finds it.
    #[test]
    fn a_flag_shows_its_kind_as_it_is_now() {
        let flag = KeptFlag {
            kind: key("on_hold"),
            note: Note::of("waiting for\nthe review").unwrap(),
        };
        let before = FlagKinds::default().shown(flag.clone());
        assert_eq!(before.to_string(), "On Hold: waiting for the review");
        let renamed = kinds("on_hold = { name = \"Paused\", color = \"blue\" }").shown(flag.clone());
        let paused = FlagKind {
            priority: Some(FlagPriority::Low),
            ..kind("Paused", FlagColor::Blue)
        };
        assert_eq!(renamed.kind, Some(paused), "still at the end, as On Hold is");
        let gone = kinds("on_hold = false").shown(flag);
        assert_eq!((&gone.key, &gone.kind), (&key("on_hold"), &None));
        assert_eq!(gone.to_string(), "Removed flag: waiting for the review");
    }

    /// Adding one keeps the defaults; a changed default keeps its place, and one turned off is gone. The user's come after,
    /// in the file's order.
    #[test]
    fn the_file_adds_to_the_defaults() {
        let keys = |kinds: FlagKinds| -> Vec<String> { kinds.offered().iter().map(|k| k.key.to_string()).collect() };
        assert_eq!(
            keys(FlagKinds::default()),
            ["needs_decision", "needs_review", "monitoring", "on_hold"]
        );
        let own = kinds(
            "zebra = { name = \"Z\", color = \"red\" }\nneeds_decision = { name = \"Decide\", color = \"red\" }\n\
             apple = { name = \"A\", color = \"red\", priority = \"low\" }\nmonitoring = false\ngone = false",
        );
        assert_eq!(own.offered()[0].kind.name, "Decide");
        let priorities: Vec<_> = own.offered().iter().filter_map(|k| k.kind.priority).collect();
        use FlagPriority::{High, Low, Normal};
        assert_eq!(priorities, [High, High, Low, Normal, Low]);
        assert_eq!(
            keys(own),
            ["needs_decision", "needs_review", "on_hold", "zebra", "apple"]
        );
        let none = DEFAULTS.map(|d| format!("{} = false", d.key)).join("\n");
        assert!(kinds(&none).offered().is_empty());
        for bad in ["a = true", "a = \"red\"", "a = { name = \"A\" }"] {
            assert!(toml::from_str::<IndexMap<FlagKey, FlagSetting>>(bad).is_err(), "{bad}");
        }
    }

    /// The user's order goes first; a kind it doesn't name comes after, and one that's gone is passed over.
    #[test]
    fn the_user_orders_the_kinds() {
        let own = kinds("later = { name = \"Later\", color = \"red\" }");
        let ordered = own.ordered(&[key("later"), key("gone"), key("on_hold")]);
        let keys: Vec<&str> = ordered.order().iter().map(|key| key.as_str()).collect();
        assert_eq!(
            keys,
            ["later", "on_hold", "needs_decision", "needs_review", "monitoring"]
        );
    }

    #[test]
    fn the_defaults_are_usable_flags() {
        for default in DEFAULTS {
            assert_eq!(
                (default.kind().check(), key(default.key).as_str()),
                (Ok(()), default.key)
            );
        }
    }

    #[test]
    fn a_new_kind_s_key_comes_from_its_name() {
        let named = |name: &str, taken: &[&str]| {
            let key = FlagKey::named(name, |key| taken.contains(&key.as_str()));
            // Whatever the name, the file takes the key.
            assert_eq!(FlagKey::try_from(key.0.clone()), Ok(key.clone()));
            key.0
        };
        assert_eq!(named("Blocked by CI", &[]), "blocked_by_ci");
        assert_eq!(named("Later!", &["later", "later_2"]), "later_3");
        assert_eq!(named("On Hold", &[]), "on_hold_2", "a default's");
        assert_eq!(named("Привет", &[]), "privet");
        assert_eq!(named("!?", &["flag"]), "flag_2", "nothing to name it by");
        let long = "x".repeat(60);
        let first = named(&long, &[]);
        assert_eq!(named(&long, &[&first]).len(), FlagKey::MAX);
    }

    #[test]
    fn keys_and_names_are_checked() {
        for bad in ["", "On Hold", "on.hold", "_x", "é", &"x".repeat(49)] {
            assert!(FlagKey::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
        let check = |name: &str, short: Option<&str>| {
            let kind = FlagKind {
                short: short.map(str::to_string),
                ..kind(name, FlagColor::Red)
            };
            FlagKinds::check(&IndexMap::from([(key("on_hold"), FlagSetting::Kind(kind))]))
        };
        assert_eq!(check("On Hold", None), Ok(()));
        assert_eq!(check("On Hold", Some("Hold")), Ok(()));
        for bad in ["", " x", "a\nb", &"x".repeat(41)] {
            assert!(check(bad, None).unwrap_err().contains("sessions.flags.on_hold"));
        }
        for bad in ["", "a\nb", &"x".repeat(17)] {
            assert!(check("On Hold", Some(bad)).unwrap_err().contains("short name"));
        }
    }

    #[test]
    fn a_note_keeps_its_lines() {
        assert_eq!(
            Note::of("\n  waiting \r\n  - for\tit\n\nthen ")
                .unwrap()
                .unwrap()
                .as_str(),
            "waiting\n  - for it\n\nthen"
        );
        assert_eq!(Note::of(" \n ").unwrap(), None);
        assert!(Note::of(&"é".repeat(Note::MAX)).is_ok());
        assert_eq!(
            Note::of(&"é".repeat(Note::MAX + 1)),
            Err(NoteTooLong { length: Note::MAX + 1 })
        );
    }

    /// The colors and priorities Settings offers are the ones the file takes.
    #[test]
    fn every_choice_is_offered() {
        for choice in FlagPriority::CHOICES {
            let priority: FlagPriority = serde_json::from_value(choice.name.into()).unwrap();
            assert_eq!(serde_json::to_value(priority).unwrap(), choice.name);
        }
        for choice in FlagColor::CHOICES {
            let color: FlagColor = serde_json::from_value(choice.name.into()).unwrap();
            assert_eq!(serde_json::to_value(color).unwrap(), choice.name);
        }
    }
}
