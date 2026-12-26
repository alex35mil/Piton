//! A session's flag: the user's own mark for "come back to this", with an optional one-line note saying why. It stays
//! until they clear it, whatever happens in the session, and the agent never sees it. Its kind is Piton's (Flagged) or
//! one the user added (`[sessions.flags]` in the host file), each with a name and a color. A session keeps its kind's
//! key ([`KeptFlag`], `state/flags.rs`); its name and color are read from the kinds each time ([`FlagKinds::shown`]), so
//! renaming or recoloring a kind shows on every session that has it, and one whose kind is gone is plain Flagged.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};

use crate::config::Choice;

/// A kind of flag's key: its name in the file, in a session's flag, and in a shortcut's action
/// (`app.flag_session_as.on_hold`). It never changes when the kind is renamed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct FlagKey(String);

/// The key of Piton's own kind.
const FLAGGED: &str = "flagged";

impl FlagKey {
    /// The longest one.
    const MAX: usize = 48;
    /// What one is, for the schemas.
    pub const PATTERN: &'static str = "[a-z0-9][a-z0-9_-]*";

    /// Piton's own kind, Flagged.
    pub fn flagged() -> Self {
        FlagKey(FLAGGED.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A new kind's key, from its name: `On Hold` is `on_hold`; `on_hold_2` when `taken`.
    pub fn named(name: &str, taken: impl Fn(&FlagKey) -> bool) -> Self {
        let slug = crate::project::name::slug(name);
        let base = slug.as_ref().map_or("flag", |slug| slug.as_str()).replace('-', "_");
        let free = |key: &FlagKey| key.as_str() != FLAGGED && !taken(key);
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

/// A kind the user added, as the file writes it: `on_hold = { name = "On Hold", color = "yellow" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlagKind {
    /// What the apps call it: `On Hold`.
    pub name: String,
    /// Its color: `red`, `orange`, `yellow`, `green`, `blue`, `purple`, or `gray`, as the theme draws it.
    pub color: FlagColor,
}

impl FlagKind {
    /// The longest name.
    const MAX_NAME: usize = 40;

    /// Why it can't be used, if it can't.
    pub fn check(&self) -> Result<(), String> {
        let name = &self.name;
        match name.trim() == name
            && !name.is_empty()
            && name.chars().count() <= Self::MAX_NAME
            && !name.contains(char::is_control)
        {
            true => Ok(()),
            false => Err(format!(
                "a flag's name is 1 to {} characters on one line",
                Self::MAX_NAME
            )),
        }
    }
}

/// Every kind of flag there is: Piton's Flagged, and the user's by key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagKinds {
    own: BTreeMap<FlagKey, FlagKind>,
}

/// A kind as the apps offer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferedKind {
    pub key: FlagKey,
    #[serde(flatten)]
    pub kind: FlagKind,
}

impl FlagKinds {
    /// The user's kinds as the file has them. Refuses a name that can't be shown, and Piton's own key.
    pub fn check(own: &BTreeMap<FlagKey, FlagKind>) -> Result<(), String> {
        own.iter().try_for_each(|(key, kind)| match key.as_str() {
            FLAGGED => Err(format!(
                "sessions.flags.{FLAGGED} is Piton's own flag; add yours under another key"
            )),
            _ => kind.check().map_err(|reason| format!("sessions.flags.{key}: {reason}")),
        })
    }

    pub fn new(own: BTreeMap<FlagKey, FlagKind>) -> Self {
        Self { own }
    }

    fn flagged() -> OfferedKind {
        OfferedKind {
            key: FlagKey::flagged(),
            kind: FlagKind {
                name: "Flagged".into(),
                color: FlagColor::Orange,
            },
        }
    }

    /// Flagged, then the user's by key.
    pub fn offered(&self) -> Vec<OfferedKind> {
        std::iter::once(Self::flagged())
            .chain(self.own.iter().map(|(key, kind)| OfferedKind {
                key: key.clone(),
                kind: kind.clone(),
            }))
            .collect()
    }

    /// The kind `key` names; Flagged when it's gone.
    pub fn of(&self, key: &FlagKey) -> OfferedKind {
        self.own.get(key).map_or_else(Self::flagged, |kind| OfferedKind {
            key: key.clone(),
            kind: kind.clone(),
        })
    }

    /// `flag` as the apps show it.
    pub fn shown(&self, flag: KeptFlag) -> ShownFlag {
        let OfferedKind { key, kind } = self.of(&flag.kind);
        ShownFlag {
            kind: key,
            name: kind.name,
            color: kind.color,
            note: flag.note,
        }
    }
}

/// What a flag says about its session: one line.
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

    /// `text` on one line, its runs of whitespace one space each; `None` when nothing is left.
    pub fn of(text: &str) -> Result<Option<Self>, NoteTooLong> {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        match line.chars().count() {
            0 => Ok(None),
            length if length > Self::MAX => Err(NoteTooLong { length }),
            _ => Ok(Some(Note(line))),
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

/// A flag as the apps show it, its kind's name and color as they are now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownFlag {
    pub kind: FlagKey,
    pub name: String,
    pub color: FlagColor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Note>,
}

impl fmt::Display for ShownFlag {
    /// `On Hold: waiting for the review`, or the name alone.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        match &self.note {
            Some(note) => write!(f, ": {}", note.as_str()),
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
            color,
        }
    }

    fn kinds(own: &[(&str, &str, FlagColor)]) -> FlagKinds {
        FlagKinds::new(
            own.iter()
                .map(|(at, name, color)| (key(at), kind(name, *color)))
                .collect(),
        )
    }

    /// A session's flag follows its kind: renamed and recolored with it, and plain Flagged, its note kept, once the kind
    /// is gone.
    #[test]
    fn a_flag_shows_its_kind_as_it_is_now() {
        let flag = KeptFlag {
            kind: key("on_hold"),
            note: Note::of("waiting for the review").unwrap(),
        };
        let before = kinds(&[("on_hold", "On Hold", FlagColor::Yellow)]).shown(flag.clone());
        assert_eq!(before.to_string(), "On Hold: waiting for the review");
        let renamed = kinds(&[("on_hold", "Paused", FlagColor::Blue)]).shown(flag.clone());
        assert_eq!((renamed.name.as_str(), renamed.color), ("Paused", FlagColor::Blue));
        let gone = FlagKinds::default().shown(flag);
        assert_eq!(gone.kind, FlagKey::flagged());
        assert_eq!(gone.to_string(), "Flagged: waiting for the review");
    }

    #[test]
    fn flagged_is_offered_first_then_the_users_by_key() {
        let offered = kinds(&[
            ("on_hold", "On Hold", FlagColor::Yellow),
            ("decide", "Needs Decision", FlagColor::Red),
        ])
        .offered();
        let keys: Vec<&str> = offered.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(keys, ["flagged", "decide", "on_hold"]);
    }

    #[test]
    fn a_new_kind_s_key_comes_from_its_name() {
        let named = |name: &str, taken: &[&str]| {
            let key = FlagKey::named(name, |key| taken.contains(&key.as_str()));
            // Whatever the name, the file takes the key.
            assert_eq!(FlagKey::try_from(key.0.clone()), Ok(key.clone()));
            key.0
        };
        assert_eq!(named("On Hold", &[]), "on_hold");
        assert_eq!(named("On Hold!", &["on_hold", "on_hold_2"]), "on_hold_3");
        assert_eq!(named("Привет", &[]), "privet");
        assert_eq!(named("!?", &["flag"]), "flag_2", "nothing to name it by");
        assert_eq!(named("Flagged", &[]), "flagged_2", "Piton's own");
        let long = "x".repeat(60);
        let first = named(&long, &[]);
        assert_eq!(named(&long, &[&first]).len(), FlagKey::MAX);
    }

    #[test]
    fn keys_and_names_are_checked() {
        for bad in ["", "On Hold", "on.hold", "_x", "é", &"x".repeat(49)] {
            assert!(FlagKey::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
        let check = |at: &str, name: &str| FlagKinds::check(&[(key(at), kind(name, FlagColor::Red))].into());
        assert_eq!(check("on_hold", "On Hold"), Ok(()));
        for bad in ["", " x", "a\nb", &"x".repeat(41)] {
            assert!(check("on_hold", bad).unwrap_err().contains("sessions.flags.on_hold"));
        }
        assert!(check("flagged", "Mine").unwrap_err().contains("Piton's own"));
    }

    #[test]
    fn a_note_is_one_line() {
        assert_eq!(
            Note::of("  waiting\nfor  it ").unwrap().unwrap().as_str(),
            "waiting for it"
        );
        assert_eq!(Note::of(" \n ").unwrap(), None);
        assert!(Note::of(&"é".repeat(Note::MAX)).is_ok());
        assert_eq!(
            Note::of(&"é".repeat(Note::MAX + 1)),
            Err(NoteTooLong { length: Note::MAX + 1 })
        );
    }

    /// The colors Settings offers are the ones the file takes.
    #[test]
    fn every_color_is_offered() {
        for choice in FlagColor::CHOICES {
            let color: FlagColor = serde_json::from_value(choice.name.into()).unwrap();
            assert_eq!(serde_json::to_value(color).unwrap(), choice.name);
        }
    }
}
