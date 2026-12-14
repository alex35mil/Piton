//! Named, complete model selections. A name is resolved only after merging the file chain.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Merge, TableValue};
use crate::{
    config::{
        GrantEntry, GrantFilter, Grants,
        model::key::{Issue, Key},
    },
    pi::models::{ModelChoice, ModelPattern, ModelSelection, Reviewer, ThinkingLevel},
};

/// Named model selections, for `sessions.defaults.models` and the apps' model dropdown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ModelsTable {
    /// Profiles by name; a nearer level's profile of the same name replaces the whole profile.
    pub profiles: BTreeMap<String, Profile>,
}

/// A complete model selection: each role optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The session's model: `provider/id` and an optional `:thinking` level (`openai-codex/gpt-6.3-astra:high`).
    /// Unset: pi's own selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    main: Option<String>,
    /// The model reviews run with: `provider/id[:thinking]`, or `@main` (the session's current model, the default) with
    /// an optional level (`@main:xhigh`).
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewer: Option<String>,
    /// The model that titles sessions: `provider/id[:thinking]` or a bare pi model pattern. Unset: pi's own selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    titles: Option<String>,
}

fn pattern(value: &str) -> Result<(), &'static str> {
    if value.is_empty() || value.starts_with('-') || value.contains(char::is_whitespace) || value.contains('\0') {
        return Err("expected a nonempty model pattern without whitespace or a leading dash");
    }
    Ok(())
}

fn selection(value: &str) -> Result<(&str, Option<ThinkingLevel>), &'static str> {
    pattern(value)?;
    match value.rsplit_once(':') {
        Some((name, level)) => Ok((name, Some(ThinkingLevel::parse(level).ok_or("unknown thinking level")?))),
        None => Ok((value, None)),
    }
}

fn fixed(name: &str) -> Result<Box<ModelSelection>, &'static str> {
    let pattern = ModelPattern::try_from(name.to_owned())?;
    Ok(Box::new(ModelSelection::Pattern(pattern)))
}

impl Profile {
    pub fn choice(&self, path: &[&str]) -> Result<ModelChoice, Issue> {
        let error = |role, reason| {
            let mut keys = path.to_vec();
            keys.push(role);
            Issue::new(Key::of(&keys), reason)
        };
        let mut choice = ModelChoice::default();
        if let Some(value) = &self.main {
            let (name, level) = selection(value).map_err(|e| error("main", e))?;
            choice.model = Some(fixed(name).map_err(|e| error("main", e))?);
            choice.thinking = level;
        }
        if let Some(value) = &self.reviewer {
            let (name, thinking) = selection(value).map_err(|e| error("reviewer", e))?;
            choice.reviewer = match name {
                "@main" => Reviewer::Follow { thinking },
                _ => Reviewer::Fixed {
                    model: fixed(name).map_err(|e| error("reviewer", e))?,
                    thinking,
                },
            };
        }
        if let Some(value) = &self.titles {
            pattern(value).map_err(|e| error("titles", e))?;
            if value.starts_with('@') {
                return Err(error("titles", "expected a pi model pattern"));
            }
            choice.titles = Some(value.as_str().into());
        }
        Ok(choice)
    }
}

pub(super) fn grant(key: &str, value: &impl Serialize) -> GrantEntry {
    GrantEntry::set(
        key,
        toml::Value::try_from(value).expect("model selections contain only strings and tables"),
    )
}

fn named(name: &str, profile: &Profile) -> GrantEntry {
    grant(&Key::of(&["models", "profiles", name]).to_string(), profile)
}

impl TableValue for ModelsTable {
    fn check(&self) -> Result<(), Issue> {
        for (name, profile) in &self.profiles {
            if name.is_empty() || name.trim() != name || name.contains(['\n', '\r']) {
                return Err(Issue::new(
                    Key::of(&["models", "profiles", name]),
                    "invalid profile name",
                ));
            }
            profile.choice(&["models", "profiles", name])?;
        }
        Ok(())
    }
    fn grants(&self) -> Grants {
        self.profiles.iter().map(|(n, p)| named(n, p)).collect()
    }
    fn gated(mut self, filter: &GrantFilter) -> (Self, Vec<GrantEntry>) {
        let mut out = vec![];
        filter.retain_map(&mut self.profiles, |n, p| Some(named(n, p)), &mut out);
        (self, out)
    }
}
impl Merge for ModelsTable {
    fn merge(&mut self, nearer: Self) {
        self.profiles.extend(nearer.profiles);
    }
}
