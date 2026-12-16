//! Sessions a chat's agent starts for the user (`start_session`): the daemon resolves the work (a tracker item, or a
//! prompt) and the session's settings, checks the chat's limit, and creates the session through the creation route as
//! the chat's start (`Caller::Agent`). Asking the user is the agent channel's (`agent/session_starts.rs`); the per-chat
//! answers it keeps live here, until the daemon restarts. See "Agents start sessions" in docs/design.md.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::{
    Daemon, RouteError,
    drafts::TargetRequest,
    route::{Caller, CreateRequest, Created},
};
use crate::{
    chat::{Chat, ChatId, ChatScope},
    config::PermissionMode,
    pi::models::{ModelChoice, ThinkingLevel},
    relations::TrackerItem,
    session::{
        self, NewCheckout, SessionKey, lock,
        started_by::{Work, holds_slot},
    },
    tracker::Listing,
};

/// How many unfinished Task sessions a chat may have started at once, unless `[chats] max_running` says.
pub const DEFAULT_MAX_RUNNING: u32 = 3;

/// What the agent asks to start.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StartWork {
    /// A tracker item, by its reference (`#12`, `ENG-12`) or link (a Linear Project's).
    Item { item: String },
    /// Work with no item: the prompt is the first prompt.
    Prompt {
        text: String,
        #[serde(default)]
        title: Option<String>,
    },
}

/// The session's settings as the user said them; each one unset is the project's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartSettings {
    /// A `[models.profiles]` name.
    #[serde(default)]
    pub profile: Option<String>,
    /// A model name, `provider/id`.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    #[serde(default)]
    pub gates: GateChoice,
}

/// The gates the user named; each unset one is the project's default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateChoice {
    #[serde(default)]
    pub plan: Option<bool>,
    #[serde(default)]
    pub submit: Option<bool>,
    #[serde(default)]
    pub ship: Option<bool>,
}

/// A start the agent asked for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    pub work: StartWork,
    /// Added to an item's first prompt.
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub settings: StartSettings,
}

/// A start resolved and checked, ready for the user's answer: what the question shows, and what's created.
#[derive(Debug, Clone)]
pub struct PlannedStart {
    pub chat: ChatId,
    pub project: PathBuf,
    pub what: Planned,
    /// The first prompt.
    pub text: String,
    pub title: Option<String>,
    pub checkout: NewCheckout,
    pub choice: ModelChoice,
    pub gates: session::gates::Gates,
    /// The settings as the user named them, for the question.
    pub settings: StartSettings,
}

/// What a planned start is.
#[derive(Debug, Clone)]
pub enum Planned {
    /// A Task's (or unclassified) item: a session of its own.
    Task { item: TrackerItem },
    /// An Epic's or a parent Task's item: its chat starts with the first prompt.
    Parent { item: TrackerItem },
    /// Work with no item.
    Prompt,
}

impl PlannedStart {
    /// The lines the start question shows.
    pub fn lines(&self) -> Vec<String> {
        let item_line = |item: &TrackerItem| match &item.reference {
            Some(reference) => format!("{reference} {}", item.title),
            None => item.title.clone(),
        };
        let mut lines = match &self.what {
            Planned::Task { item } => vec![format!("Task: {}", item_line(item))],
            Planned::Parent { item } => vec![format!("Starts its chat: {}", item_line(item))],
            Planned::Prompt => vec![format!(
                "Prompt: {}",
                self.text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect::<String>()
            )],
        };
        lines.push(format!("Project: {}", self.project.display()));
        lines.push(match &self.checkout {
            NewCheckout::Worker { name } => format!("In its worker: {name}"),
            NewCheckout::NewWorker => "In a new worker".into(),
            NewCheckout::Source => "In the project's checkout".into(),
        });
        let named = [
            self.settings.profile.as_ref().map(|p| format!("profile {p}")),
            self.settings.model.as_ref().map(|m| format!("model {m}")),
            self.settings.thinking.map(|t| format!("thinking {}", t.as_str())),
        ];
        let named: Vec<String> = named.into_iter().flatten().collect();
        lines.push(match named.is_empty() {
            true => "Models: the project's defaults".into(),
            false => format!("Models: {}", named.join(", ")),
        });
        let gate = |waits: bool| if waits { "asks you" } else { "on its own" };
        lines.push(format!(
            "Gates: plan {}, submit {}, ship {}",
            gate(self.gates.plan),
            gate(self.gates.submit),
            gate(self.gates.ship)
        ));
        lines
    }
}

/// Why a start wasn't made, for the agent to tell the user.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartRefusal {
    /// Only a project's or a parent's chat starts sessions.
    #[error("only a project's or an Epic's chat starts sessions")]
    NotAProjectChat,
    #[error("the chat's limit is reached: {} of {max_running} started Tasks are unfinished; start more as they finish", running.len())]
    LimitReached { max_running: u32, running: Vec<SessionKey> },
    #[error("{reference} isn't in the tracker: {message}")]
    ItemNotFound { reference: String, message: String },
    #[error("instructions go with an item; put them in the prompt")]
    InstructionsWithPrompt,
    #[error("name a profile or a model, not both")]
    ProfileAndModel,
    #[error("{message}")]
    Settings { message: String },
    #[error(transparent)]
    Route(#[from] RouteError),
}

/// What a created start is.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Started {
    Session {
        session: Box<session::SessionEntry>,
    },
    /// An Epic's or a parent Task's item started its chat.
    Chat {
        chat: ChatId,
    },
    /// The repository's trust is the user's to decide first, in the apps.
    TrustNeeded,
}

/// The model choice and gates a start launches with: the profile or model and thinking the user named over the
/// project's defaults, and each gate the user named over its default.
fn resolve_settings(
    settings: &StartSettings,
    defaults: &super::SessionDefaults,
) -> Result<(ModelChoice, session::gates::Gates), StartRefusal> {
    let choice = match (&settings.profile, &settings.model) {
        (Some(_), Some(_)) => return Err(StartRefusal::ProfileAndModel),
        (Some(name), None) => defaults
            .profiles
            .get(name)
            .cloned()
            .ok_or_else(|| StartRefusal::Settings {
                message: format!("no profile {name:?} in [models.profiles]"),
            })?,
        (None, Some(model)) => ModelChoice {
            model: Some(Box::new(crate::pi::models::ModelSelection::Pattern(
                crate::pi::models::ModelPattern::try_from(model.clone()).map_err(|e| StartRefusal::Settings {
                    message: format!("model {model:?}: {e}"),
                })?,
            ))),
            ..defaults.choice.clone()
        },
        (None, None) => defaults.choice.clone(),
    };
    let choice = match settings.thinking {
        Some(thinking) => ModelChoice {
            thinking: Some(thinking),
            ..choice
        },
        None => choice,
    };
    let given = settings.gates;
    let gates = session::gates::Gates {
        plan: given.plan.unwrap_or(defaults.gates.plan),
        submit: given.submit.unwrap_or(defaults.gates.submit),
        ship: given.ship.unwrap_or(defaults.gates.ship),
    };
    Ok((choice, gates))
}

/// A chat kind's limit: `[chats.project] max_running` or `[chats.parent] max_running`, else the default. The app's chat
/// starts nothing.
fn max_running(scope: &ChatScope, table: &crate::config::tables::chats::ChatsTable) -> u32 {
    match scope {
        ChatScope::Project { .. } => table.project.max_running,
        ChatScope::Parent { .. } => table.parent.max_running,
        ChatScope::App => Some(0),
    }
    .unwrap_or(DEFAULT_MAX_RUNNING)
}

/// The chats the user allowed to start sessions until the daemon restarts ("Allow for this chat").
#[derive(Debug, Default)]
pub struct Grants(std::sync::Mutex<BTreeSet<ChatId>>);

impl Grants {
    pub fn allow(&self, chat: ChatId) {
        lock(&self.0).insert(chat);
    }

    pub fn allowed(&self, chat: ChatId) -> bool {
        lock(&self.0).contains(&chat)
    }
}

impl Daemon {
    /// The chat a session belongs to, when it's a project's or a parent's chat: the only chats that start sessions.
    pub fn starting_chat(&self, session: SessionKey) -> Result<Chat, StartRefusal> {
        let chat = self
            .chat_of_session(session)
            .map_err(|_| StartRefusal::NotAProjectChat)?;
        match chat.scope {
            ChatScope::Project { .. } | ChatScope::Parent { .. } => Ok(chat),
            ChatScope::App => Err(StartRefusal::NotAProjectChat),
        }
    }

    /// What `[sessions.permissions] start_by_agent` says in `project`, under the user's trust.
    pub fn start_permission(&self, project: &Path) -> Result<PermissionMode, StartRefusal> {
        let config = self
            .project_config(project)
            .map_err(|message| StartRefusal::Settings { message })?;
        let sessions = config
            .sessions
            .map_err(|e| StartRefusal::Settings { message: e.to_string() })?;
        Ok(sessions.permissions.start_by_agent())
    }

    /// The per-chat answers ("for this chat").
    pub fn start_grants(&self) -> &Grants {
        &self.session_starts
    }

    /// Resolves and checks a start: the work, the settings, the placement, and the chat's limit. Nothing is created.
    pub async fn plan_start(
        self: &Arc<Self>,
        chat: &Chat,
        request: StartRequest,
    ) -> Result<PlannedStart, StartRefusal> {
        let project = chat.scope.source().ok_or(StartRefusal::NotAProjectChat)?.to_path_buf();
        let defaults = self.session_defaults(&project)?;
        let (choice, gates) = resolve_settings(&request.settings, &defaults)?;
        let (what, text, title, checkout) = match request.work.clone() {
            StartWork::Prompt { text, title } => {
                if request.instructions.is_some() {
                    return Err(StartRefusal::InstructionsWithPrompt);
                }
                (Planned::Prompt, text, title, defaults.checkout.clone())
            }
            StartWork::Item { item } => {
                let (item, prompt) = self.find_item(&project, &item).await?;
                let text = match request.instructions.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
                    Some(instructions) => format!("{prompt}{instructions}"),
                    None => prompt,
                };
                let checkout = {
                    let (daemon, source, id) = (self.clone(), project.clone(), item.id.clone());
                    tokio::task::spawn_blocking(move || daemon.item_worker(&source, &id))
                        .await
                        .map_err(|e| StartRefusal::Settings { message: e.to_string() })?
                        .map_err(|e| StartRefusal::Settings { message: e.to_string() })?
                };
                let checkout = match checkout {
                    Some(name) => NewCheckout::Worker { name },
                    None => NewCheckout::NewWorker,
                };
                // The relations' kind first (a parent Task they record), else the tracker's: as the route decides.
                let what = match self.item_start(&project, &item).await? {
                    super::chats::ItemStart::ParentChat => Planned::Parent { item },
                    super::chats::ItemStart::Session => Planned::Task { item },
                };
                (what, text, None, checkout)
            }
        };
        let planned = PlannedStart {
            chat: chat.id,
            project,
            what,
            text,
            title,
            checkout,
            choice,
            gates,
            settings: request.settings,
        };
        self.check_limit(&chat.scope, &planned)?;
        Ok(planned)
    }

    /// The chat's started Tasks that are still unfinished, when a new Task would pass its kind's `max_running`.
    fn check_limit(&self, scope: &ChatScope, planned: &PlannedStart) -> Result<(), StartRefusal> {
        match planned.what {
            Planned::Task { .. } => {}
            Planned::Parent { .. } | Planned::Prompt => return Ok(()),
        }
        let table = self
            .project_config(&planned.project)
            .ok()
            .and_then(|config| config.chats.ok())
            .unwrap_or_default();
        let max_running = max_running(scope, &table);
        let running = self.running_starts(planned.chat);
        match running.len() >= max_running as usize {
            true => Err(StartRefusal::LimitReached { max_running, running }),
            false => Ok(()),
        }
    }

    /// The sessions `chat` started for an item whose Task is unfinished (`holds_slot`).
    pub fn running_starts(&self, chat: ChatId) -> Vec<SessionKey> {
        self.records
            .standalone()
            .into_iter()
            .filter(|record| record.started_by == session::StartedBy::Chat { chat })
            // An archived session's worker is gone: its work isn't the chat's to wait on.
            .filter(|record| match &record.placement {
                session::Placement::Source { .. }
                | session::Placement::Worker {
                    worker: session::WorkerPlacement::Active { .. } | session::WorkerPlacement::Pending { .. },
                } => true,
                session::Placement::Worker {
                    worker: session::WorkerPlacement::Archived { .. },
                } => false,
            })
            .filter_map(|record| {
                let item = record.item.as_ref()?;
                let status = self
                    .kept_tracker_item(&item.id)
                    .and_then(|view| view.status)
                    .map(|kept| kept.value);
                let work = match self.work(&record.project, &item.id) {
                    Some(work) => Work::Entity {
                        pull_request: !work.pull_requests.is_empty(),
                    },
                    None => Work::NoEntity,
                };
                holds_slot(status.as_ref(), work).then_some(record.key)
            })
            .collect()
    }

    /// The item `reference` names in `project`: the relations' record first (its first prompt from the recorded kind),
    /// else the tracker's search, as the apps' tracker step finds it. With its first prompt.
    async fn find_item(&self, project: &Path, reference: &str) -> Result<(TrackerItem, String), StartRefusal> {
        let not_found = |message: String| StartRefusal::ItemNotFound {
            reference: reference.to_string(),
            message,
        };
        let recorded = lock(&self.state).workflow_entity_item(project, reference.trim());
        match recorded {
            Ok(Some((item, Some(kind)))) => {
                let kind = match kind {
                    crate::relations::WorkflowEntityKind::Epic => crate::tracker::ItemKind::Epic,
                    crate::relations::WorkflowEntityKind::Task | crate::relations::WorkflowEntityKind::ParentTask => {
                        crate::tracker::ItemKind::Task {
                            parent: crate::tracker::Parent::None,
                        }
                    }
                };
                let prompt = crate::tracker::prompt_for(&kind, item.reference.as_deref(), &item.title);
                return Ok((item, prompt));
            }
            // A planned Task not started yet has no kind recorded: the tracker says.
            Ok(Some((_, None)) | None) => {}
            Err(e) => crate::log!("relations: can't look {reference} up in {}: {e}", project.display()),
        }
        match self.tracker_search(project, reference.trim()).await {
            Ok(Listing::Ready { items, .. }) => {
                let wanted = reference.trim();
                let found = items.into_iter().find(|item| {
                    item.reference.as_deref() == Some(wanted) || item.url == wanted || item.id.to_string() == wanted
                });
                match found {
                    Some(found) => Ok((
                        TrackerItem {
                            id: found.id,
                            reference: found.reference,
                            title: found.title,
                            url: Some(found.url),
                        },
                        found.prompt,
                    )),
                    None => Err(not_found("the tracker didn't find it".into())),
                }
            }
            Ok(Listing::WorkflowsOff { .. }) => Err(not_found("the project doesn't use workflows".into())),
            Ok(Listing::NoTracker(_)) => Err(not_found("the project has no tracker".into())),
            Err(e) => Err(not_found(e.to_string())),
        }
    }

    /// Creates a planned start through the creation route, as the chat's.
    pub async fn make_start(self: &Arc<Self>, planned: PlannedStart) -> Result<Started, StartRefusal> {
        let caller = Caller::Agent { chat: planned.chat };
        match planned.what {
            Planned::Parent { item } => {
                let chat = self
                    .start_parent(&planned.project, item, planned.text, planned.choice, planned.gates)
                    .await?;
                // Its messages to its parent come back here when its item has no parent of its own.
                if let Err(e) = lock(&self.state).set_chat_started_by(chat, planned.chat) {
                    crate::log!("chat {chat}: can't record that chat {} started it: {e}", planned.chat);
                }
                Ok(Started::Chat { chat })
            }
            Planned::Task { item } => {
                self.create_start(
                    planned.project,
                    planned.checkout,
                    Some(item),
                    planned.choice,
                    planned.gates,
                    planned.text,
                    None,
                    caller,
                )
                .await
            }
            Planned::Prompt => {
                self.create_start(
                    planned.project,
                    planned.checkout,
                    None,
                    planned.choice,
                    planned.gates,
                    planned.text,
                    planned.title,
                    caller,
                )
                .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_start(
        self: &Arc<Self>,
        project: PathBuf,
        checkout: NewCheckout,
        item: Option<TrackerItem>,
        choice: ModelChoice,
        gates: session::gates::Gates,
        text: String,
        title: Option<String>,
        caller: Caller,
    ) -> Result<Started, StartRefusal> {
        let runtime = self.session_defaults(&project)?.runtime;
        let target = TargetRequest::NewSession {
            project,
            checkout: Some(checkout),
            runtime: Some(runtime),
            item,
            choice: Some(Box::new(choice)),
            gates: Some(gates),
        };
        let created = self
            .create_session(
                CreateRequest::Direct {
                    target: Box::new(target),
                    text,
                    title,
                },
                caller,
            )
            .await?;
        Ok(match created {
            Created::Session(entry) => Started::Session { session: entry },
            Created::Chat(chat) => Started::Chat { chat },
            Created::TrustNeeded(_) => Started::TrustNeeded,
        })
    }

    /// An Epic's or a parent Task's item: its chat starts with the first prompt. A chat with no session yet takes the
    /// chosen gates as its own and the chosen models for its first session; one already in use keeps its own.
    async fn start_parent(
        self: &Arc<Self>,
        project: &Path,
        item: TrackerItem,
        text: String,
        choice: ModelChoice,
        gates: session::gates::Gates,
    ) -> Result<ChatId, StartRefusal> {
        let scope = ChatScope::Parent {
            source: project.to_path_buf(),
            item: item.clone(),
        };
        let unused = {
            let state = lock(&self.state);
            match state.chat_known(&scope) {
                Ok(false) => true,
                Ok(true) => state
                    .chat_for(&scope, session::now_ms())
                    .map(|chat| chat.session.is_none() && chat.chain.is_empty())
                    .unwrap_or(false),
                Err(_) => false,
            }
        };
        let first = unused.then(|| choice.clone());
        let chat = self.start_in_parent_chat(project, item, text, None, first).await?;
        if unused && let Err(e) = lock(&self.state).set_chat_gates(chat, gates) {
            crate::log!("chat {chat}: can't keep the gates it was started with: {e}");
        }
        // Its next sessions run with the models it was started with, as its gates stay.
        if unused && let Err(e) = self.keep_chat_models(chat, &choice) {
            crate::log!("chat {chat}: can't keep the models it was started with: {e}");
        }
        Ok(chat)
    }

    /// The project's configuration under the user's trust.
    fn project_config(&self, project: &Path) -> Result<crate::config::Resolved, String> {
        let workspace = crate::launch::resolve_workspace(project).map_err(|e| e.to_string())?;
        let trust = self.trust_state(&workspace).map_err(|e| e.to_string())?;
        crate::config::resolve(
            &workspace,
            &self.config().paths,
            crate::launch::SessionRuntime::Sandbox,
            &trust.filter(),
        )
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_strictly() {
        let item: StartRequest = serde_json::from_value(serde_json::json!({
            "work": {"kind": "item", "item": "#12"},
            "instructions": "keep it small",
            "settings": {"profile": "deep", "gates": {"plan": true}},
        }))
        .unwrap();
        assert_eq!(item.work, StartWork::Item { item: "#12".into() });
        assert_eq!(item.settings.gates.plan, Some(true));
        assert_eq!(item.settings.gates.ship, None);
        let prompt: StartRequest =
            serde_json::from_value(serde_json::json!({"work": {"kind": "prompt", "text": "fix x"}})).unwrap();
        assert_eq!(prompt.settings, StartSettings::default());
        assert!(serde_json::from_value::<StartRequest>(serde_json::json!({"work": {"kind": "item"}})).is_err());
        assert!(
            serde_json::from_value::<StartRequest>(
                serde_json::json!({"work": {"kind": "prompt", "text": "x"}, "runtime": "host"})
            )
            .is_err(),
            "the runtime isn't the agent's to choose"
        );
        assert!(
            serde_json::from_value::<StartRequest>(
                serde_json::json!({"work": {"kind": "prompt", "text": "x"}, "settings": {"gates": {"merge": true}}})
            )
            .is_err()
        );
    }

    /// What the user named wins over the project's defaults, one part at a time; a profile and a model together, or a
    /// profile that isn't defined, or a malformed model, are refused.
    #[test]
    fn settings_resolve_over_the_project_s_defaults() {
        use crate::pi::models::{ModelSelection, Reviewer};
        let deep = ModelChoice {
            model: Some(Box::new(ModelSelection::Pattern(
                "anthropic/opus".to_string().try_into().unwrap(),
            ))),
            thinking: Some(ThinkingLevel::High),
            ..ModelChoice::default()
        };
        let defaults = super::super::SessionDefaults {
            choice: ModelChoice {
                reviewer: Reviewer::Follow {
                    thinking: Some(ThinkingLevel::Xhigh),
                },
                ..ModelChoice::default()
            },
            gates: session::gates::Gates::default(),
            profiles: [("deep".to_string(), deep.clone())].into(),
            ..Default::default()
        };
        let resolve = |settings: StartSettings| resolve_settings(&settings, &defaults);

        let (choice, gates) = resolve(StartSettings::default()).unwrap();
        assert_eq!(choice, defaults.choice);
        assert_eq!(gates, session::gates::Gates::default());

        let (choice, _) = resolve(StartSettings {
            profile: Some("deep".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(choice, deep, "a profile is a whole selection");

        let (choice, _) = resolve(StartSettings {
            model: Some("openai/gpt".into()),
            thinking: Some(ThinkingLevel::Low),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(choice.thinking, Some(ThinkingLevel::Low));
        assert_eq!(
            choice.reviewer, defaults.choice.reviewer,
            "the rest stays the project's"
        );
        assert!(matches!(choice.model.as_deref(), Some(ModelSelection::Pattern(_))));

        let (_, gates) = resolve(StartSettings {
            gates: GateChoice {
                plan: Some(true),
                ship: Some(false),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            gates,
            session::gates::Gates {
                plan: true,
                submit: true,
                ship: false
            }
        );

        let both = StartSettings {
            profile: Some("deep".into()),
            model: Some("openai/gpt".into()),
            ..Default::default()
        };
        assert!(matches!(resolve(both), Err(StartRefusal::ProfileAndModel)));
        let unknown = StartSettings {
            profile: Some("none".into()),
            ..Default::default()
        };
        assert!(matches!(resolve(unknown), Err(StartRefusal::Settings { .. })));
        let malformed = StartSettings {
            model: Some("no slash".into()),
            ..Default::default()
        };
        assert!(matches!(resolve(malformed), Err(StartRefusal::Settings { .. })));
    }

    /// Each chat kind reads its own limit; unset is the default.
    #[test]
    fn each_chat_kind_has_its_own_limit() {
        let table: crate::config::tables::chats::ChatsTable =
            toml::from_str("[project]\nmax_running = 1\n[parent]\nmax_running = 3").unwrap();
        let project = ChatScope::Project { source: "/p".into() };
        let parent = ChatScope::Parent {
            source: "/p".into(),
            item: TrackerItem {
                id: "github:o/r#1".parse().unwrap(),
                reference: None,
                title: "E".into(),
                url: None,
            },
        };
        assert_eq!(max_running(&project, &table), 1);
        assert_eq!(max_running(&parent, &table), 3);
        assert_eq!(max_running(&project, &Default::default()), DEFAULT_MAX_RUNNING);
    }

    #[test]
    fn the_question_names_the_work_its_place_and_settings() {
        let planned = PlannedStart {
            chat: 1,
            project: "/p/app".into(),
            what: Planned::Task {
                item: TrackerItem {
                    id: "github:o/app#12".parse().unwrap(),
                    reference: Some("#12".into()),
                    title: "Fix login".into(),
                    url: None,
                },
            },
            text: "/task #12 Fix login ".into(),
            title: None,
            checkout: NewCheckout::Worker {
                name: "12-fix-login".into(),
            },
            choice: ModelChoice::default(),
            gates: session::gates::Gates {
                plan: true,
                submit: true,
                ship: false,
            },
            settings: StartSettings {
                profile: Some("deep".into()),
                ..Default::default()
            },
        };
        let lines = planned.lines();
        assert_eq!(lines[0], "Task: #12 Fix login");
        assert!(lines.contains(&"In its worker: 12-fix-login".to_string()));
        assert!(lines.contains(&"Models: profile deep".to_string()));
        assert!(lines.contains(&"Gates: plan asks you, submit asks you, ship on its own".to_string()));
    }

    #[test]
    fn grants_last_for_their_chat() {
        let grants = Grants::default();
        assert!(!grants.allowed(3));
        grants.allow(3);
        assert!(grants.allowed(3));
        assert!(!grants.allowed(4));
    }
}
