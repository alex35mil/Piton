//! The user's theme token overrides as Settings › Appearance shows them: every token in sections by area, with its value as
//! the theme in use draws it, and the user's override of it. Each override (a customization) is a client setting of
//! its own, keyed by where it applies (every theme, one theme, one of a theme's palettes) and its token, with the
//! token's name, type, section, and Advanced flag from the theme's token catalog. Only the overrides in effect on the
//! connection's device are listed: every theme's, the theme in use's own, and its palettes in use's colors.

use serde::Serialize;
use serde_json::Value;

use super::{AppliesInfo, Change, Destination, Place, Section, SetError, SettingInfo, Target, ValueType};
use crate::config::{
    Amount, AppearanceGroup, CustomizationTarget, Device, KeyPath, ResolvedTheme, Scope, Token, TokenGroup, TokenPlace,
    TokenType,
};

/// What a customization's key names: where it applies, and its token.
#[derive(Debug, Clone)]
pub struct Customization {
    pub target: CustomizationTarget,
    pub token: &'static Token,
}

/// Why a customization can't be set.
#[derive(Debug, thiserror::Error)]
pub enum CustomizationError {
    #[error("{key}: {reason}")]
    Token { key: String, reason: String },
}

impl Customization {
    /// The customization `key` names, when it's a key of `[appearance.tokens]` or `[appearance.overrides]`: `None` for
    /// any other key, an error for one whose token doesn't exist or can't be set there.
    pub fn of_key(key: &str) -> Option<Result<Self, CustomizationError>> {
        let path = KeyPath::parse(key).ok()?;
        let (target, token) = CustomizationTarget::parse(&path)?;
        // Fonts and shape are catalog entries of their own (Settings › Appearance's Fonts and Shape): their keys are the
        // catalog's.
        if super::catalog_entry(Scope::Client, key).is_some() {
            return None;
        }
        Some(Self::new(target, token))
    }

    /// `token` customized where `target` applies, when it can be set there.
    pub fn new(target: CustomizationTarget, token: &str) -> Result<Self, CustomizationError> {
        let found = crate::config::token_named(token)
            .filter(|t| crate::config::token_settable(t) && target.place().takes(t.token_type));
        match found {
            Some(token) => Ok(Self { target, token }),
            None => Err(CustomizationError::Token {
                key: target.key(token).to_string(),
                reason: match crate::config::token_named(token) {
                    None => "no such token".into(),
                    Some(t) if !crate::config::token_settable(t) => "it follows shape.corner and can't be set".into(),
                    Some(t) => match target.place() {
                        TokenPlace::Theme => format!("a {} token is set in a palette", t.token_type.name()),
                        TokenPlace::Palette => "a palette sets colors only".into(),
                    },
                },
            }),
        }
    }

    pub fn key(&self) -> String {
        self.target.key(self.token.key).to_string()
    }
}

/// Checks a change to a customization, as for any client setting: its value has the token's type (`null` removes it
/// from `section`), and `section` says which device section.
pub fn validate(customization: Customization, value: &Value, destination: Destination) -> Result<Change, SetError> {
    let key = customization.key();
    let value = match value {
        Value::Null => None,
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Some(check(&customization, value)?)
        }
    };
    let target = match (destination.local, destination.section) {
        (Some(_), _) => return Err(SetError::NoLocal { key }),
        (None, None) => return Err(SetError::NoSection { key }),
        (None, Some(section)) => Target::Section {
            section,
            device: destination.device,
        },
    };
    Ok(Change {
        scope: Scope::Client,
        key,
        value,
        target,
    })
}

/// `value` as the file writes it, when it has the token's type.
fn check(customization: &Customization, value: &Value) -> Result<Value, CustomizationError> {
    let key = customization.key();
    let invalid = |reason: String| CustomizationError::Token {
        key: key.clone(),
        reason,
    };
    let raw: toml::Value = serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
    crate::config::check_token_value(&key, customization.token.key, &raw, customization.target.place())
        .map_err(|e| invalid(e.to_string()))?;
    // A plain number stays in the token's range; an expression's value depends on the theme.
    if let (Some(amount), Some(number)) = (customization.token.amount, value.as_f64())
        && !amount.takes(number)
    {
        let Amount { min, max, .. } = amount;
        return Err(invalid(match max {
            Some(max) => format!("it goes from {min} to {max}"),
            None => format!("it's at least {min}"),
        }));
    }
    Ok(value.clone())
}

/// A token as Settings lists it: its name, its section (`group`), whether it waits under Advanced, and its type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenInfo {
    pub key: &'static str,
    pub title: &'static str,
    pub group: TokenGroup,
    pub group_title: &'static str,
    /// Whether its section holds colors, which Settings shows from the palette it's showing, after the rest.
    pub group_colors: bool,
    pub summary: &'static str,
    pub advanced: bool,
    pub token_type: TokenValueType,
}

/// Every token the user can set, by section in Settings' order (`TokenGroup::ORDER`: the colors last), each section's
/// in the catalog's order. The ones Fonts and Shape show have their own rows, so they're left out.
pub fn tokens() -> Vec<TokenInfo> {
    TokenGroup::ORDER
        .iter()
        .flat_map(|group| crate::config::TOKENS.iter().filter(move |t| t.group == *group))
        .filter(|t| crate::config::token_settable(t) && !shown_elsewhere(t.key))
        .map(|t| TokenInfo {
            key: t.key,
            title: t.title,
            group: t.group,
            group_title: t.group.title(),
            group_colors: t.group.colors(),
            summary: t.summary,
            advanced: t.advanced,
            token_type: TokenValueType::of(t),
        })
        .collect()
}

/// Whether Settings › Appearance shows `token` in a row of its own (Fonts, Shape) for every theme.
fn shown_elsewhere(token: &str) -> bool {
    super::catalog_entry(Scope::Client, &CustomizationTarget::EveryTheme.key(token).to_string()).is_some()
}

/// One override as the apps show it: where it applies, its token, and its setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomizationInfo {
    pub target: CustomizationTarget,
    pub token: &'static str,
    pub setting: SettingInfo,
}

/// The overrides in effect for `theme`, the theme `device` draws: every theme's, `theme`'s own, and its light and dark
/// palettes' colors, as `device` sees them. Overrides of other themes and palettes do nothing here, so they're left
/// out, as is a token the catalog doesn't know (the file's check refuses it, so a file that has one isn't in use).
pub fn list(appearance: &AppearanceGroup, theme: &ResolvedTheme, device: Device) -> Vec<CustomizationInfo> {
    let in_effect = |target: &CustomizationTarget| match target {
        CustomizationTarget::EveryTheme => true,
        CustomizationTarget::Theme { theme: id } => *id == theme.theme,
        CustomizationTarget::Palette { theme: id, palette } => {
            *id == theme.theme && (*palette == theme.light.id || *palette == theme.dark.id)
        }
    };
    appearance
        .customizations()
        .into_iter()
        .filter(|(target, _, _)| in_effect(target))
        .filter_map(|(target, token, value)| {
            let token = crate::config::token_named(token)?;
            let key = target.key(token.key).to_string();
            // Fonts and shape for every theme are Settings' own rows.
            if super::catalog_entry(Scope::Client, &key).is_some() {
                return None;
            }
            let written = serde_json::to_value(value).unwrap_or(Value::Null);
            let (value, location) = super::resolve_client(&written, device);
            Some(CustomizationInfo {
                token: token.key,
                setting: SettingInfo {
                    key,
                    scope: Scope::Client,
                    value: value.unwrap_or(Value::Null),
                    location,
                    value_type: ValueType::Token {
                        token: TokenValueType::of(token),
                    },
                    applies: AppliesInfo::Live,
                    place: Place {
                        section: Section::Appearance,
                        subsection: token.group.title(),
                        advanced: token.advanced,
                        widget: None,
                    },
                    title: token.title,
                    description: Some(token.summary),
                    warning: None,
                    sorted: None,
                },
                target,
            })
        })
        .collect()
}

/// A token's type as the apps take it: what decides its control. A length or a number has its range, step, and unit; a
/// weight or a keyword its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TokenValueType {
    Color,
    Length(Amount),
    Number(Amount),
    FontFamily,
    FontWeight { names: &'static [&'static str] },
    Keyword { names: &'static [&'static str] },
}

impl TokenValueType {
    fn of(token: &Token) -> Self {
        // The catalog gives every length and number one (its test).
        let amount = || token.amount.expect("a length or a number has its amount");
        match token.token_type {
            TokenType::Color => Self::Color,
            TokenType::Length => Self::Length(amount()),
            TokenType::Number => Self::Number(amount()),
            TokenType::FontFamily => Self::FontFamily,
            TokenType::FontWeight => Self::FontWeight {
                names: &crate::config::FontWeight::NAMES,
            },
            TokenType::Keyword(names) => Self::Keyword { names },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(theme: &str, palette: &str) -> CustomizationTarget {
        CustomizationTarget::Palette {
            theme: theme.into(),
            palette: palette.into(),
        }
    }

    fn destination(section: Option<crate::config::DeviceSection>) -> Destination {
        Destination {
            local: None,
            section,
            device: Device::Mac,
        }
    }

    #[test]
    fn every_target_has_its_key_and_reads_it_back() {
        let targets = [
            (CustomizationTarget::EveryTheme, "appearance.tokens.\"space.m\""),
            (
                CustomizationTarget::Theme { theme: "neon".into() },
                "appearance.overrides.neon.tokens.\"space.m\"",
            ),
            (
                palette("neon", "night"),
                "appearance.overrides.neon.palettes.night.\"space.m\"",
            ),
        ];
        for (target, key) in targets {
            assert_eq!(target.key("space.m").to_string(), key);
            let path = KeyPath::parse(key).unwrap();
            assert_eq!(CustomizationTarget::parse(&path), Some((target, "space.m")));
        }
        assert_eq!(
            CustomizationTarget::parse(&KeyPath::parse("appearance.theme").unwrap()),
            None
        );
    }

    #[test]
    fn a_token_fits_only_where_it_can_be_set() {
        assert!(Customization::new(palette("piton", "graphite"), "color.accent.fg").is_ok());
        assert!(Customization::new(CustomizationTarget::EveryTheme, "space.m").is_ok());
        let refused = [
            (CustomizationTarget::EveryTheme, "color.accent.fg", "set in a palette"),
            (palette("piton", "graphite"), "space.m", "colors only"),
            (CustomizationTarget::EveryTheme, "corner.m", "follows shape.corner"),
            (CustomizationTarget::EveryTheme, "no.such", "no such token"),
        ];
        for (target, key, reason) in refused {
            let error = Customization::new(target, key).unwrap_err().to_string();
            assert!(error.contains(reason), "{key}: {error}");
        }
    }

    #[test]
    fn fonts_and_shape_keys_stay_catalog_entries() {
        assert!(Customization::of_key(super::super::TEXT_FONT).is_none());
        assert!(Customization::of_key("appearance.tokens.\"shape.corner\"").is_none());
        assert!(Customization::of_key("appearance.theme").is_none());
        assert!(matches!(
            Customization::of_key("appearance.tokens.\"space.m\""),
            Some(Ok(_))
        ));
        assert!(matches!(
            Customization::of_key("appearance.tokens.\"color.accent.fg\""),
            Some(Err(_))
        ));
        let keys: Vec<&str> = tokens().iter().map(|t| t.key).collect();
        assert!(!keys.contains(&"font.body.family") && !keys.contains(&"shape.corner"));
        assert!(keys.contains(&"color.accent.fg") && keys.contains(&"space.m"));
        assert!(!keys.contains(&"corner.m"), "derived corners can't be set");
    }

    /// Every section Settings lists shows something before its Advanced fold.
    #[test]
    fn every_section_shows_a_token() {
        let listed = tokens();
        let mut groups: Vec<TokenGroup> = Vec::new();
        for token in &listed {
            if !groups.contains(&token.group) {
                groups.push(token.group);
            }
        }
        for group in groups {
            assert!(
                listed.iter().any(|t| t.group == group && !t.advanced),
                "{} has only Advanced tokens",
                group.title()
            );
        }
    }

    #[test]
    fn values_are_checked_against_the_token_type() {
        let every = destination(Some(crate::config::DeviceSection::Default));
        let accent = || Customization::new(palette("piton", "graphite"), "color.accent.fg").unwrap();
        assert!(validate(accent(), &serde_json::json!("#7AE7FF"), every).is_ok());
        assert!(validate(accent(), &serde_json::json!("{color.info.fg}"), every).is_ok());
        assert!(validate(accent(), &serde_json::json!(12), every).is_err());
        let spacing = || Customization::new(CustomizationTarget::EveryTheme, "space.m").unwrap();
        assert!(validate(spacing(), &serde_json::json!(14), every).is_ok());
        assert!(validate(spacing(), &serde_json::json!("{font.body.size} * 0.75"), every).is_ok());
        assert!(validate(spacing(), &serde_json::json!("wide"), every).is_err());
        // A plain number stays in the token's range.
        let opacity = || Customization::new(CustomizationTarget::EveryTheme, "control.pressed.opacity").unwrap();
        assert!(validate(opacity(), &serde_json::json!(0.65), every).is_ok());
        assert!(validate(opacity(), &serde_json::json!(1.5), every).is_err());
        let lines = || Customization::new(CustomizationTarget::EveryTheme, "prompt.lines.max").unwrap();
        assert!(validate(lines(), &serde_json::json!(0), every).is_err());
        // A client setting always names its section, a reset too.
        assert!(matches!(
            validate(spacing(), &Value::Null, destination(None)),
            Err(SetError::NoSection { .. })
        ));
    }

    /// Only what changes the theme in use: every theme's, its own, and its palettes in use's. Another theme's or an
    /// unused palette's override waits in the file.
    #[test]
    fn only_the_overrides_in_effect_are_listed() {
        let themes = crate::config::ThemeCatalog::new([(
            "neon".to_string(),
            "name = \"Neon\"\n[palettes.night]\nname = \"Night\"\nappearance = \"dark\"\n\
             [palettes.day]\nname = \"Day\"\nappearance = \"light\"\n"
                .to_string(),
        )])
        .unwrap();
        let appearance: AppearanceGroup = toml::from_str(
            "theme = \"neon\"\nmode = \"dark\"\n\
             [tokens]\n\"space.m\" = { default = 12, iphone = 10 }\n\"font.body.family\" = \"Inter\"\n\
             [overrides.neon.tokens]\n\"row.inset\" = 6\n\
             [overrides.neon.palettes.night]\n\"color.accent.fg\" = \"#7AE7FF\"\n\
             [overrides.neon.palettes.dusk]\n\"color.accent.fg\" = \"#FF00AA\"\n\
             [overrides.piton.tokens]\n\"row.inset\" = 2\n",
        )
        .unwrap();
        let theme =
            crate::config::resolve_theme(&themes, &appearance.selection(Device::Iphone), Device::Iphone).unwrap();
        let list = list(&appearance, &theme, Device::Iphone);
        let keys: Vec<&str> = list.iter().map(|c| c.setting.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "appearance.tokens.\"space.m\"",
                "appearance.overrides.neon.tokens.\"row.inset\"",
                "appearance.overrides.neon.palettes.night.\"color.accent.fg\"",
            ],
            "the text font is Fonts' own row; dusk isn't in use; piton isn't the theme"
        );
        assert_eq!(list[0].setting.value, serde_json::json!(10));
        assert_eq!(list[0].setting.title, "Medium Spacing");
        assert_eq!(list[0].setting.place.subsection, "Spacing and Layout");
        assert_eq!(list[2].target, palette("neon", "night"));
    }
}
