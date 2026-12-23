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

/// Why a choice has no form in the files.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnwritableChoice {
    /// `main` is `provider/id:level`: a level has nothing to follow.
    #[error("a thinking level is saved with a model: choose the model too")]
    LevelWithoutModel,
    /// The name reads back as something else: `openrouter/x:free` ends in what the file takes for a level.
    #[error("{name} can't be saved without a thinking level: the file reads what follows its last colon as one")]
    NeedsLevel { name: String },
    #[error("{name}: {reason}")]
    Invalid { name: String, reason: String },
}

/// `name[:level]`, once it reads back as the same name and level.
fn written(name: String, level: Option<ThinkingLevel>) -> Result<String, UnwritableChoice> {
    let text = match level {
        Some(level) => format!("{name}:{}", level.as_str()),
        None => name.clone(),
    };
    match selection(&text) {
        Ok(read) if read == (name.as_str(), level) => Ok(text),
        Ok(_) => Err(UnwritableChoice::NeedsLevel { name }),
        Err(_) if level.is_none() && name.contains(':') && pattern(&name).is_ok() => {
            Err(UnwritableChoice::NeedsLevel { name })
        }
        Err(reason) => Err(UnwritableChoice::Invalid {
            name,
            reason: reason.into(),
        }),
    }
}

impl Profile {
    /// `choice` as the files write it: the inverse of [`Profile::choice`]. A picked model's exact reference becomes its
    /// `provider/id` name.
    pub fn of(choice: &ModelChoice) -> Result<Self, UnwritableChoice> {
        let main = match (&choice.model, choice.thinking) {
            (Some(model), level) => Some(written(model.name(), level)?),
            (None, None) => None,
            (None, Some(_)) => return Err(UnwritableChoice::LevelWithoutModel),
        };
        let reviewer = match &choice.reviewer {
            Reviewer::Follow { thinking: None } => None,
            Reviewer::Follow { thinking } => Some(written("@main".into(), *thinking)?),
            Reviewer::Fixed { model, thinking } => Some(written(model.name(), *thinking)?),
        };
        let profile = Self {
            main,
            reviewer,
            titles: choice.titles.as_deref().map(str::to_string),
        };
        // The file's own check of each name, so a refusal names the choice, not a file.
        profile.choice(&[]).map_err(|issue| UnwritableChoice::Invalid {
            name: issue.key.to_string(),
            reason: issue.reason,
        })?;
        Ok(profile)
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pi::models::ModelRef;

    /// What a file writes reads back as the same text, whichever roles and levels it sets.
    #[test]
    fn every_form_survives_the_round_trip() {
        for text in [
            "",
            "main = 'p/a'",
            "main = 'p/team/a:high'",
            "main = 'p/a:free:low'",
            "reviewer = '@main:xhigh'",
            "main = 'p/a:off'\nreviewer = 'q/b'\ntitles = 'haiku'",
            "reviewer = 'q/b:max'\ntitles = 'q/b:off'",
        ] {
            let profile: Profile = toml::from_str(text).unwrap();
            assert_eq!(Profile::of(&profile.choice(&[]).unwrap()), Ok(profile), "{text}");
        }
        // Following Main is what an unset reviewer does.
        let follows: Profile = toml::from_str("reviewer = '@main'").unwrap();
        assert_eq!(Profile::of(&follows.choice(&[]).unwrap()), Ok(Profile::default()));
    }

    /// A model picked from a list is an exact reference, written by its name.
    #[test]
    fn picked_models_are_written_by_name() {
        let exact = |id: &str| Box::new(ModelSelection::Exact(ModelRef::new("p", id)));
        let choice = |model, thinking, reviewer| ModelChoice {
            model,
            thinking,
            reviewer,
            titles: None,
        };
        let fixed = |id: &str, thinking| Reviewer::Fixed {
            model: exact(id),
            thinking,
        };
        let high = Some(ThinkingLevel::High);
        let written = Profile::of(&choice(Some(exact("a")), high, fixed("b", None))).unwrap();
        assert_eq!(
            toml::to_string(&written).unwrap(),
            "main = \"p/a:high\"\nreviewer = \"p/b\"\n"
        );
        assert_eq!(
            Profile::of(&choice(None, high, Reviewer::default())),
            Err(UnwritableChoice::LevelWithoutModel)
        );
        let needs = Err(UnwritableChoice::NeedsLevel {
            name: "p/x:free".into(),
        });
        assert_eq!(
            Profile::of(&choice(Some(exact("x:free")), None, Reviewer::default())),
            needs
        );
        assert_eq!(Profile::of(&choice(None, None, fixed("x:free", None))), needs);
        // An id ending in a level's name would read back as that level.
        assert!(matches!(
            Profile::of(&choice(Some(exact("x:high")), None, Reviewer::default())),
            Err(UnwritableChoice::NeedsLevel { .. })
        ));
        assert!(Profile::of(&choice(Some(exact("x:free")), high, fixed("x:free", high))).is_ok());
    }
}
