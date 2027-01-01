//! Which model a session runs with: a model by provider and id ([`ModelRef`]), a thinking level ([`ThinkingLevel`]),
//! and the models a workspace's new session can use, with the model and level pi would start it with
//! ([`ModelList`]). A live session's list is its pi's (`get_available_models`); before a session runs, `providers.mjs` asks
//! pi's SDK in the workspace's launch, as `providers` does, and the answer is cached until a file that decides it
//! changes.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    lookup::{self, Key, Script, ScriptError},
    providers,
};
use crate::launch::oneoff;

/// A model, as pi names it: `--provider provider --model id`, `set_model {provider, modelId}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub id: String,
}

impl ModelRef {
    pub fn new(provider: &str, id: &str) -> Self {
        ModelRef {
            provider: provider.into(),
            id: id.into(),
        }
    }

    /// What `pi --model` takes.
    pub fn pattern(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// pi's thinking levels, lowest first. `xhigh` and `max` exist only on models that support them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    /// What pi's `--thinking` and `set_thinking_level` take.
    pub fn as_str(self) -> &'static str {
        match self {
            ThinkingLevel::Off => "off",
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Xhigh => "xhigh",
            ThinkingLevel::Max => "max",
        }
    }

    /// pi's name for a level; `None` for one this build doesn't know.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(ThinkingLevel::Off),
            "minimal" => Some(ThinkingLevel::Minimal),
            "low" => Some(ThinkingLevel::Low),
            "medium" => Some(ThinkingLevel::Medium),
            "high" => Some(ThinkingLevel::High),
            "xhigh" => Some(ThinkingLevel::Xhigh),
            "max" => Some(ThinkingLevel::Max),
            _ => None,
        }
    }
}

/// A configured name stays whole until pi knows the providers. A picker choice already names one
/// provider and one id, either of which can contain slashes. Never turn it back into a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModelSelection {
    Exact(ModelRef),
    Pattern(ModelPattern),
}

/// A qualified main or reviewer name without its separate thinking suffix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ModelPattern(String);

impl TryFrom<String> for ModelPattern {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let (first, rest) = value.split_once('/').ok_or("expected provider/id")?;
        if first.is_empty()
            || first.starts_with(['@', '-'])
            || first.contains(':')
            || rest.is_empty()
            || value.contains('\0')
            || value.contains(char::is_whitespace)
        {
            return Err("expected provider/id");
        }
        Ok(Self(value))
    }
}

impl ModelSelection {
    /// Its `provider/id` name, as the files write it.
    pub fn name(&self) -> String {
        match self {
            Self::Exact(reference) => reference.pattern(),
            Self::Pattern(ModelPattern(name)) => name.clone(),
        }
    }

    /// Only names with several possible boundaries need discovery, then confirmation after startup.
    pub fn provider_pattern(&self) -> Option<&ModelPattern> {
        match self {
            Self::Exact(_) => None,
            Self::Pattern(pattern) => pattern.0.match_indices('/').nth(1).map(|_| pattern),
        }
    }

    pub async fn resolve(
        &self,
        discover: impl AsyncFnOnce(&str) -> Result<ModelRef, crate::launch::LaunchError>,
    ) -> Result<ModelRef, crate::launch::LaunchError> {
        if let Some(pattern) = self.provider_pattern() {
            return discover(&pattern.0).await;
        }
        match self {
            Self::Exact(reference) => Ok(reference.clone()),
            Self::Pattern(ModelPattern(name)) => {
                let (provider, id) = name.split_once('/').expect("validated qualified pattern");
                Ok(ModelRef::new(provider, id))
            }
        }
    }
}

impl ModelPattern {
    /// Startup may have installed a package the offline lookup could not see. Require Pi's
    /// actual selection to match its longest provider prefix, even if that provider lacks auth.
    pub fn verify_provider(&self, live: &ModelList) -> Result<(), ProviderMismatch> {
        let name = self.0.to_lowercase();
        let expected = live
            .providers
            .iter()
            .filter(|id| name.starts_with(&format!("{}/", id.to_lowercase())))
            .max_by_key(|id| id.len());
        match (&live.default.model, expected) {
            (Some(model), Some(id)) if model.provider == *id => Ok(()),
            (Some(_) | None, Some(_) | None) => Err(ProviderMismatch {
                pattern: self.0.clone(),
            }),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Couldn't confirm the provider for {pattern} after pi started. Pick the exact model and retry.")]
pub struct ProviderMismatch {
    pattern: String,
}

/// Selection is kept as intent: following the model and following its thinking level are independent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reviewer {
    Follow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<ThinkingLevel>,
    },
    Fixed {
        model: Box<ModelSelection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<ThinkingLevel>,
    },
}

impl Default for Reviewer {
    fn default() -> Self {
        Self::Follow { thinking: None }
    }
}

/// The reviewers a session's reviews use, in order: a list wherever it's kept and sent. A review runs one so far, so a list
/// of another length is refused when it's read, never cut. The fixed length is on purpose: once it's a longer list (#39),
/// whatever counts on one reviewer stops compiling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Reviewer>")]
pub struct Reviewers([Reviewer; 1]);

/// Why a list of reviewers can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewersError {
    #[error("an empty list names no reviewer: name one")]
    None,
    #[error("reviews run one reviewer for now, and this lists {count}: name only one")]
    Several { count: usize },
}

impl TryFrom<Vec<Reviewer>> for Reviewers {
    type Error = ReviewersError;

    fn try_from(list: Vec<Reviewer>) -> Result<Self, Self::Error> {
        <[Reviewer; 1]>::try_from(list)
            .map(Self)
            .map_err(|list| match list.len() {
                0 => ReviewersError::None,
                count => ReviewersError::Several { count },
            })
    }
}

impl From<Reviewer> for Reviewers {
    fn from(reviewer: Reviewer) -> Self {
        Self([reviewer])
    }
}

impl Reviewers {
    /// The one a review runs.
    pub fn one(&self) -> &Reviewer {
        let [reviewer] = &self.0;
        reviewer
    }
}

/// The model and thinking level chosen for a new session: either may be left to pi's default. The model is boxed: a
/// choice sits in every first run's state, and most have none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Box<ModelSelection>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    #[serde(default)]
    pub reviewers: Reviewers,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titles: Option<Box<str>>,
}

impl ModelChoice {
    #[cfg(test)]
    pub fn new(model: Option<ModelRef>, thinking: Option<ThinkingLevel>) -> Self {
        ModelChoice {
            model: model.map(|model| Box::new(ModelSelection::Exact(model))),
            thinking,
            ..Self::default()
        }
    }

    /// Nothing chosen: pi's defaults.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The model and thinking level a session runs with, as its pi last reported them (`get_state`): kept in its record so
/// every launch passes it and pi never picks another (docs/pi-findings.md, "Resuming a session's model").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionModel {
    pub model: ModelRef,
    pub thinking: ThinkingLevel,
}

impl SessionModel {
    /// What a launch passes for it.
    pub fn main(&self) -> MainModel {
        MainModel {
            model: Some(self.model.clone()),
            thinking: Some(self.thinking),
        }
    }
}

/// What goes on pi's command line after resolving a configured selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MainModel {
    pub model: Option<ModelRef>,
    pub thinking: Option<ThinkingLevel>,
}

impl MainModel {
    /// This choice, with what it leaves unset taken from `other`.
    pub fn or(self, other: MainModel) -> MainModel {
        MainModel {
            model: self.model.or(other.model),
            thinking: self.thinking.or(other.thinking),
        }
    }

    /// The model and level a session runs with, once both are known.
    pub fn session(self) -> Option<SessionModel> {
        Some(SessionModel {
            model: self.model?,
            thinking: self.thinking?,
        })
    }

    /// pi's arguments for the choice: `--model` and `--thinking`, each only when chosen.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(model) = &self.model {
            args.extend([
                "--provider".into(),
                model.provider.clone(),
                "--model".into(),
                model.id.clone(),
            ]);
        }
        if let Some(thinking) = self.thinking {
            args.extend(["--thinking".into(), thinking.as_str().into()]);
        }
        args
    }
}

/// A model a session can use, with the thinking levels it supports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub thinking: Vec<ThinkingLevel>,
    /// The SDK's default on launch. Live RPC lists instead use the session's current level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_thinking: Option<ThinkingLevel>,
}

/// What a session would start with when nothing is chosen: pi's default model (none when no model is usable) and
/// thinking level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
    pub model: Option<ModelRef>,
    pub thinking: ThinkingLevel,
}

/// The models a session can use, and what it starts with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelList {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub profiles: std::collections::BTreeMap<String, ModelChoice>,
    /// Provider names before credential filtering. An unavailable longer prefix still owns its name.
    pub providers: Vec<String>,
    pub models: Vec<ModelOption>,
    pub default: Defaults,
    /// For a chat's live session, what the configured default is now, complete: this list is its pi's, whose `default` is
    /// what the session runs on. None when nothing can say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_default: Option<SessionModel>,
}

impl ModelList {
    /// `main` with what it leaves unset as a new session with this list starts: pi's default model at its level, or a
    /// named model at that model's own default level.
    pub fn complete(&self, main: MainModel) -> MainModel {
        let level = match &main.model {
            None => self.default.thinking,
            Some(model) => self
                .models
                .iter()
                .find(|option| option.provider == model.provider && option.id == model.id)
                .and_then(|option| option.default_thinking)
                .unwrap_or(self.default.thinking),
        };
        main.or(MainModel {
            model: self.default.model.clone(),
            thinking: Some(level),
        })
    }
}

impl ModelOption {
    /// From one of pi's model objects (`get_available_models`): its levels from its capabilities, as pi's
    /// `getSupportedThinkingLevels` decides them. `None` for an object without a provider or id.
    pub fn from_pi(model: &serde_json::Value) -> Option<Self> {
        let text = |key: &str| model.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
        let provider = text("provider")?;
        let id = text("id")?;
        let name = text("name").unwrap_or_else(|| id.clone());
        Some(ModelOption {
            provider,
            id,
            name,
            thinking: supported_levels(model),
            default_thinking: None,
        })
    }
}

/// pi's `getSupportedThinkingLevels`: `off` alone for a model without reasoning; otherwise every level up to `high`
/// that its `thinkingLevelMap` doesn't turn off (`null`), and `xhigh` and `max` only when the map names them.
pub fn supported_levels(model: &serde_json::Value) -> Vec<ThinkingLevel> {
    if model.get("reasoning").and_then(serde_json::Value::as_bool) != Some(true) {
        return vec![ThinkingLevel::Off];
    }
    let map = model.get("thinkingLevelMap");
    [
        ThinkingLevel::Off,
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
        ThinkingLevel::Max,
    ]
    .into_iter()
    .filter(|level| {
        let mapped = map.and_then(|m| m.get(level.as_str()));
        match level {
            ThinkingLevel::Xhigh | ThinkingLevel::Max => mapped.is_some_and(|v| !v.is_null()),
            ThinkingLevel::Off
            | ThinkingLevel::Minimal
            | ThinkingLevel::Low
            | ThinkingLevel::Medium
            | ThinkingLevel::High => !mapped.is_some_and(serde_json::Value::is_null),
        }
    })
    .collect()
}

/// Why a workspace's models couldn't be listed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ListError {
    /// pi's package folder wasn't found, or the run failed: `message` says how.
    #[error("listing pi's models failed: {message}")]
    Failed { message: String },
}

impl From<ScriptError> for ListError {
    fn from(e: ScriptError) -> Self {
        ListError::Failed { message: e.to_string() }
    }
}

/// The files whose change can change a list: what decides a provider lookup, and pi's credentials (`auth.json`, whose
/// modification time is read, never its contents).
pub fn watched(agent_dir: &Path, checkout: &Path) -> Vec<PathBuf> {
    let mut files = providers::watched(agent_dir, checkout);
    files.push(agent_dir.join("auth.json"));
    files
}

/// Lists, each kept while its watched files are as they were. A failed list isn't kept.
pub type Cache = lookup::Cache<Key, ModelList>;

/// Lists the models in `launch`, in `key`'s workspace.
pub async fn list(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    args: &[String],
    key: &Key,
) -> Result<ModelList, ListError> {
    let script = Script {
        source: providers::SCRIPT,
        args: vec!["list".into()],
        input: serde_json::to_string(&args[1..]).expect("pi arguments are strings"),
    };
    let out = lookup::run_script(
        launch,
        tokens,
        &args[0],
        &key.package,
        &key.workspace,
        key.project_trusted,
        script,
    )
    .await?;
    parse(&out)
}

/// The line before the answer: anything above it is what extensions printed while they loaded.
const MARKER: &str = "__PITON_MODELS__";

/// The answer as `providers.mjs` prints it: levels as pi names them, so a level this build doesn't know is dropped, not a
/// failure.
#[derive(Deserialize)]
struct Answer {
    providers: Vec<String>,
    models: Vec<AnswerModel>,
    default: AnswerDefault,
}

#[derive(Deserialize)]
struct AnswerModel {
    provider: String,
    id: String,
    name: String,
    thinking: Vec<String>,
    default_thinking: ThinkingLevel,
}

#[derive(Deserialize)]
struct AnswerDefault {
    model: Option<ModelRef>,
    thinking: String,
}

fn parse(stdout: &str) -> Result<ModelList, ListError> {
    let answer: Answer = lookup::answer(stdout, MARKER)?;
    Ok(ModelList {
        profiles: Default::default(),
        providers: answer.providers,
        models: answer
            .models
            .into_iter()
            .map(|m| ModelOption {
                provider: m.provider,
                id: m.id,
                name: m.name,
                default_thinking: Some(m.default_thinking),
                thinking: m.thinking.iter().filter_map(|l| ThinkingLevel::parse(l)).collect(),
            })
            .collect(),
        default: Defaults {
            model: answer.default.model,
            thinking: ThinkingLevel::parse(&answer.default.thinking).unwrap_or(ThinkingLevel::Off),
        },
        chat_default: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What's kept and sent is a list of one; another length is refused with its reason, also inside a choice.
    #[test]
    fn reviewers_are_a_list_of_one() {
        let fixed = Reviewer::Fixed {
            model: Box::new(ModelSelection::Exact(ModelRef::new("p", "b"))),
            thinking: Some(ThinkingLevel::Low),
        };
        for reviewer in [Reviewer::default(), fixed] {
            let choice = ModelChoice {
                reviewers: reviewer.clone().into(),
                ..ModelChoice::default()
            };
            let json = serde_json::to_value(&choice).unwrap();
            assert_eq!(json, serde_json::json!({ "reviewers": [reviewer] }));
            assert_eq!(serde_json::from_value::<ModelChoice>(json).unwrap(), choice);
        }
        let refusal = |list: serde_json::Value| {
            serde_json::from_value::<ModelChoice>(serde_json::json!({ "reviewers": list }))
                .unwrap_err()
                .to_string()
        };
        let follow = serde_json::json!({"kind": "follow"});
        assert_eq!(refusal(serde_json::json!([])), ReviewersError::None.to_string());
        assert_eq!(
            refusal(serde_json::json!([follow, follow])),
            ReviewersError::Several { count: 2 }.to_string()
        );
    }

    #[test]
    fn a_choice_passes_only_what_was_chosen() {
        assert!(MainModel::default().args().is_empty());
        let both = MainModel {
            model: Some(ModelRef::new("anthropic", "claude-sonnet-4")),
            thinking: Some(ThinkingLevel::High),
        };
        assert_eq!(
            both.args(),
            [
                "--provider",
                "anthropic",
                "--model",
                "claude-sonnet-4",
                "--thinking",
                "high"
            ]
        );
        let thinking = MainModel {
            model: None,
            thinking: Some(ThinkingLevel::Off),
        };
        assert_eq!(thinking.args(), ["--thinking", "off"]);
    }

    #[test]
    fn a_choice_takes_what_it_leaves_unset_from_the_sessions_model() {
        let kept = SessionModel {
            model: ModelRef::new("claude-code", "claude-opus-5-5"),
            thinking: ThinkingLevel::High,
        };
        assert_eq!(MainModel::default().or(kept.main()), kept.main());
        let chat = MainModel {
            model: Some(ModelRef::new("faux", "faux-2")),
            thinking: None,
        };
        assert_eq!(
            chat.or(kept.main()),
            MainModel {
                model: Some(ModelRef::new("faux", "faux-2")),
                thinking: Some(ThinkingLevel::High),
            }
        );
        assert_eq!(MainModel::default().or(MainModel::default()), MainModel::default());
    }

    #[test]
    fn levels_follow_the_models_capabilities() {
        use ThinkingLevel::*;
        let levels = |model: serde_json::Value| supported_levels(&model);
        assert_eq!(levels(serde_json::json!({"reasoning": false})), [Off]);
        assert_eq!(levels(serde_json::json!({})), [Off]);
        assert_eq!(
            levels(serde_json::json!({"reasoning": true})),
            [Off, Minimal, Low, Medium, High]
        );
        assert_eq!(
            levels(
                serde_json::json!({"reasoning": true, "thinkingLevelMap": {"minimal": null, "xhigh": "x", "max": null}})
            ),
            [Off, Low, Medium, High, Xhigh]
        );
    }

    #[test]
    fn answers_parse() {
        let answer = |json: &str| format!("extension noise\n{MARKER}\n{json}\n");
        let list = parse(&answer(
            r#"{"providers":["faux"],"models":[{"provider":"faux","id":"faux-1","name":"Faux 1","thinking":["off","high","future"],"default_thinking":"high"}],
                "default":{"model":{"provider":"faux","id":"faux-1"},"thinking":"high"}}"#,
        ))
        .unwrap();
        assert_eq!(list.models[0].thinking, [ThinkingLevel::Off, ThinkingLevel::High]);
        assert_eq!(list.default.thinking, ThinkingLevel::High);
        assert_eq!(list.default.model.unwrap().pattern(), "faux/faux-1");
        let none = parse(&answer(
            r#"{"providers":[],"models":[],"default":{"model":null,"thinking":"off"}}"#,
        ))
        .unwrap();
        assert!(none.models.is_empty() && none.default.model.is_none());
        assert!(matches!(parse("garbage"), Err(ListError::Failed { .. })));
    }

    /// What a followed default leaves unset is what a new session starts with, never what ran before.
    #[test]
    fn a_list_completes_a_main_model_as_a_new_session_starts() {
        let option = |id: &str, level| ModelOption {
            provider: "p".into(),
            id: id.into(),
            name: id.into(),
            thinking: vec![ThinkingLevel::Low, ThinkingLevel::Medium, ThinkingLevel::High],
            default_thinking: level,
        };
        let list = ModelList {
            profiles: Default::default(),
            providers: vec!["p".into()],
            models: vec![
                option("a", Some(ThinkingLevel::High)),
                option("b", Some(ThinkingLevel::Low)),
            ],
            default: Defaults {
                model: Some(ModelRef::new("p", "a")),
                thinking: ThinkingLevel::Medium,
            },
            chat_default: None,
        };
        let main = |id: Option<&str>, thinking| MainModel {
            model: id.map(|id| ModelRef::new("p", id)),
            thinking,
        };
        assert_eq!(
            list.complete(main(None, None)),
            main(Some("a"), Some(ThinkingLevel::Medium))
        );
        assert_eq!(
            list.complete(main(Some("b"), None)),
            main(Some("b"), Some(ThinkingLevel::Low)),
            "a named model starts at its own level"
        );
        assert_eq!(
            list.complete(main(None, Some(ThinkingLevel::High))),
            main(Some("a"), Some(ThinkingLevel::High))
        );
        let set = main(Some("gone"), Some(ThinkingLevel::Low));
        assert_eq!(list.complete(set.clone()), set);
    }

    #[test]
    fn the_cache_drops_a_list_when_credentials_change() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let files = watched(&agent, dir.path());
        let key = |env: u64| Key {
            package: "/pi".into(),
            workspace: dir.path().into(),
            runtime: crate::launch::SessionRuntime::Host,
            project_trusted: false,
            launch: env,
        };
        let list = ModelList {
            providers: Vec::new(),
            profiles: Default::default(),
            models: Vec::new(),
            default: Defaults {
                model: None,
                thinking: ThinkingLevel::Off,
            },
            chat_default: None,
        };
        let cache = Cache::default();
        cache.put(key(1), files, &list);
        assert_eq!(cache.get(&key(1)), Some(list.clone()));
        // Another environment (a key set there) is another list.
        assert_eq!(cache.get(&key(2)), None);
        // A sign-in writes auth.json.
        std::fs::write(agent.join("auth.json"), "{}").unwrap();
        assert_eq!(cache.get(&key(1)), None);
    }

    /// The real pi on this machine, when one is installed, with a scratch agent directory whose settings load the faux
    /// extension: its provider, which only an extension registers, is listed and is the default. Skipped where pi or
    /// node isn't on PATH.
    #[tokio::test]
    async fn lists_an_extensions_models_with_the_installed_pi() {
        let path = std::env::var("PATH").unwrap_or_default();
        if !path.split(':').any(|d| Path::new(d).join("pi").is_file()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        // A copy of its own: pi caches a compiled extension by path, and a cold one shows the registration race
        // `providers.mjs` waits out.
        let faux = dir.path().join("faux-extension.ts");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/faux-extension.ts"),
            &faux,
        )
        .unwrap();
        std::fs::write(
            agent.join("settings.json"),
            serde_json::json!({"extensions": [faux], "defaultProvider": "faux", "defaultModel": "faux-1", "modelThinkingLevels": {"faux/faux-2":"high"}}).to_string(),
        )
        .unwrap();
        let mut env: crate::launch::Env = std::env::vars().collect();
        env.insert("PI_CODING_AGENT_DIR".into(), agent.to_string_lossy().into_owned());
        env.insert("PI_OFFLINE".into(), "1".into());
        let Ok(package) = lookup::package("pi", &env) else {
            return;
        };
        let launch = oneoff::Launch::new(
            &crate::project::place::CheckoutPlace::at(&repo).unwrap(),
            &crate::trust::WorkspaceTrust::nothing(),
            &crate::config::DaemonConfig::for_tests(),
            &crate::launch::Prepared::Host {
                env: env.clone(),
                origins: Default::default(),
                proxy: None,
                fnox_files: Vec::new(),
            },
            &Default::default(),
        )
        .unwrap();
        let tokens = std::sync::Arc::new(crate::agent::Tokens::default());
        let key = Key {
            package,
            workspace: repo,
            runtime: crate::launch::SessionRuntime::Host,
            project_trusted: false,
            launch: lookup::launch_digest(&env, &["pi".into()]),
        };
        let list = list(&launch, &tokens, &["pi".into()], &key).await.unwrap();
        assert!(
            list.models.iter().any(|m| m.provider == "faux" && m.id == "faux-1"),
            "{list:?}"
        );
        assert_eq!(list.default.thinking, ThinkingLevel::Off);
        assert_eq!(
            list.models.iter().find(|m| m.id == "faux-2").unwrap().default_thinking,
            Some(ThinkingLevel::High)
        );
        assert_eq!(list.default.model.map(|m| m.pattern()).as_deref(), Some("faux/faux-1"));
    }
}
