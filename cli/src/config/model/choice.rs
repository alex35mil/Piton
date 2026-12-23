//! Values a key takes, described for people: each name as written, with an optional line saying what it does. The
//! types that own the values (a profile, a preset, an access) list them, so the apps' controls and the files agree.

use serde::Serialize;

/// One value a key takes, as written, and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub name: &'static str,
    /// Its name in Settings, when capitalizing `name` doesn't make one (`save-explicit`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<&'static str>,
}

impl Choice {
    pub const fn plain(name: &'static str) -> Self {
        Self {
            name,
            title: None,
            description: None,
        }
    }

    pub const fn described(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            title: None,
            description: Some(description),
        }
    }

    pub const fn titled(name: &'static str, title: &'static str, description: &'static str) -> Self {
        Self {
            name,
            title: Some(title),
            description: Some(description),
        }
    }

    /// `names` as choices without descriptions.
    pub const fn plain_all<const N: usize>(names: [&'static str; N]) -> [Choice; N] {
        let mut choices = [Choice::plain(""); N];
        let mut i = 0;
        while i < N {
            choices[i] = Choice::plain(names[i]);
            i += 1;
        }
        choices
    }
}

/// One item a list of choices may hold (a preset), with the options an entry of it may set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ListChoice {
    #[serde(flatten)]
    pub choice: Choice,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub options: &'static [ChoiceOption],
}

/// An option an item of a list may set, written in the item's table (`{ name = "pi-claude-code", login = "keychain" }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ChoiceOption {
    /// The key in the item's table.
    pub key: &'static str,
    /// Its name in Settings.
    pub title: &'static str,
    pub values: &'static [Choice],
    /// The value when no file sets it.
    pub default: &'static str,
}

impl ListChoice {
    /// The option written as `key`.
    pub fn option(&self, key: &str) -> Option<&'static ChoiceOption> {
        self.options.iter().find(|option| option.key == key)
    }
}
