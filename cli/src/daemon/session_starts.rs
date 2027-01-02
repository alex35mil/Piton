//! Sessions an agent starts for the user (`start_session`): a project's or a parent's chat, or any standalone session
//! (a thread, or a session in a worker). The daemon resolves the work (a tracker item, or a prompt) and the session's
//! settings, checks the cap on working sessions (`[sessions] max_working`, counted in the project's pool), and creates
//! the session through the creation route as the starter's (`Caller::Agent`). Asking the user is the agent channel's
//! (`agent/session_starts.rs`); the per-starter answers it keeps live here, until the daemon restarts. See "Agents start
//! sessions" in docs/design.md.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::{
    Daemon, RouteError,
    chats::{ItemStart, ParentItem, gates_over},
    drafts::TargetRequest,
    route::{Caller, CreateRequest, OwnSession},
};
use crate::{
    chat::{Chat, ChatId, ChatSubject, models::ChatModels},
    config::{
        PermissionMode,
        tables::sessions::{CapPool, DEFAULT_MAX_WORKING, SessionPermission, WorkingCap},
    },
    pi::models::{ModelChoice, ThinkingLevel},
    project::{identity::ProjectId, place::CheckoutPlace},
    relations::{TrackerItem, TrackerItemId, WorkflowEntityKind},
    session::{self, ListedState, NewCheckout, SessionEntry, SessionKey, SessionStatus, Starter, gates::Gates, lock},
    tracker::Listing,
};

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

impl StartSettings {
    /// The models of a parent's chat it starts, `choice` being what the start resolved to: the chat's own when the user
    /// named any part of it, else the default, followed.
    fn chat_models(&self, choice: &ModelChoice) -> ChatModels {
        match (&self.profile, &self.model, self.thinking) {
            (None, None, None) => ChatModels::Default,
            (Some(_) | None, Some(_) | None, Some(_) | None) => ChatModels::Own { choice: choice.clone() },
        }
    }
}

/// The gates the user named; each unset one is the project's default, or for a parent its chat's (`parent_gates`).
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

impl GateChoice {
    /// `gates` with the ones the user named in their place.
    fn over(self, gates: Gates) -> Gates {
        Gates {
            plan: self.plan.unwrap_or(gates.plan),
            submit: self.submit.unwrap_or(gates.submit),
            ship: self.ship.unwrap_or(gates.ship),
        }
    }
}

/// The gates a start gives a parent, whose chat is `chat` when it has one: a used chat keeps what it has; any other takes
/// the ones the user named, over its own, else over what a parent takes from the project's `defaults`.
fn parent_gates(chat: Option<&Chat>, named: GateChoice, defaults: Gates) -> Gates {
    let kept = chat
        .and_then(|chat| gates_over(chat, || defaults))
        .unwrap_or_else(|| defaults.for_parent());
    match chat.is_some_and(Chat::used) {
        true => kept,
        false => named.over(kept),
    }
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

/// An agent that may start sessions, with what its starts need: its project.
#[derive(Debug, Clone)]
pub struct StartingAgent {
    pub starter: Starter,
    /// Its project's source checkout: where everything it starts runs.
    pub project: PathBuf,
    /// Its project, whose chats it starts parents in. Once that was moved with a link left behind, the repository at `place`
    /// has a number of its own. None for the Assistant's.
    pub project_id: Option<ProjectId>,
    /// That source as it was found when the agent asked: a lookup or the user's answer may take long, and what it starts is
    /// for no other repository.
    pub place: CheckoutPlace,
}

/// A session counted against a cap: working now, or being created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkingSession {
    pub session: SessionKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub project: PathBuf,
    /// Its item's reference (`#12`), when it has an item with one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

/// Whether a listed session counts against the cap: its pi is running a turn (or being woken with a message, which the
/// list shows as working), or it's being created. Idle, waiting for the user, stopping, stopped, and failed don't.
fn counts_as_working(state: &ListedState) -> bool {
    match state {
        ListedState::Creating { .. } => true,
        ListedState::Live { live } => match live.status {
            SessionStatus::Working => true,
            SessionStatus::Idle | SessionStatus::NeedsInput | SessionStatus::Stopping => false,
        },
        ListedState::Failed { .. }
        | ListedState::Stopped
        | ListedState::Deleting
        | ListedState::DeleteFailed { .. }
        | ListedState::ClearFailed { .. } => false,
    }
}

/// A start resolved and checked, ready for the user's answer: what the question shows, and what's created.
#[derive(Debug, Clone)]
pub struct PlannedStart {
    pub starter: Starter,
    pub project: PathBuf,
    pub what: Planned,
    /// The first prompt.
    pub text: String,
    pub title: Option<String>,
    pub checkout: NewCheckout,
    pub choice: ModelChoice,
    /// The gates it starts with, as the question shows them; decided again when it's made (`Daemon::start_gates`).
    pub gates: Gates,
    /// The project's default gates, which `gates` comes from where the user named none.
    pub default_gates: Gates,
    /// The settings as the user named them, for the question.
    pub settings: StartSettings,
}

/// The item a start names, found: its first prompt, and what starting it starts, so nothing asks the tracker again.
struct FoundItem {
    item: TrackerItem,
    prompt: String,
    start: ItemStart,
}

impl FoundItem {
    /// Work the relations record, with the prompt a listed item of its kind gets.
    fn recorded(item: TrackerItem, kind: WorkflowEntityKind, workflows: &crate::config::Workflows) -> Self {
        use crate::tracker::{ItemKind, Parent, first_prompt};
        let start = ItemStart::of_recorded(kind);
        let kind = match kind {
            WorkflowEntityKind::Epic => ItemKind::Epic,
            WorkflowEntityKind::Task | WorkflowEntityKind::ParentTask => ItemKind::Task { parent: Parent::None },
        };
        let prompt = first_prompt(workflows, &item.id, &kind, item.reference.as_deref(), &item.title);
        Self { item, prompt, start }
    }
}

/// What a planned start is.
#[derive(Debug, Clone)]
pub enum Planned {
    /// A Task's (or unclassified) item: a session of its own.
    Task { item: TrackerItem },
    /// An Epic's or a parent Task's item: its chat starts with the first prompt.
    Parent { parent: ParentItem },
    /// Work with no item.
    Prompt,
}

impl Planned {
    /// The start as the relations record its item now: a Task that became a parent since it was planned (the user's answer
    /// can take minutes) starts its chat. `recorded` reads the item's kind.
    fn recheck(self, recorded: impl FnOnce(&TrackerItemId) -> Option<WorkflowEntityKind>) -> Self {
        match self {
            Planned::Task { item } => match recorded(&item.id).map(ItemStart::of_recorded) {
                Some(ItemStart::ParentChat { kind }) => Planned::Parent {
                    parent: ParentItem { item, kind },
                },
                Some(ItemStart::Session) | None => Planned::Task { item },
            },
            Planned::Parent { parent } => Planned::Parent { parent },
            Planned::Prompt => Planned::Prompt,
        }
    }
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
            Planned::Parent { parent } => vec![format!("Starts its chat: {}", item_line(&parent.item))],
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
    /// The Assistant, which has no project, starts no sessions; nor does a session that's gone.
    #[error("only a session or a project's or parent's chat starts sessions; the Assistant has no project")]
    NotAStarter,
    #[error("{} sessions are working in {pool} (max {max_working}); start more when some finish", working.len())]
    LimitReached {
        max_working: u32,
        pool: CapPool,
        working: Vec<WorkingSession>,
    },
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

/// The model choice a start launches with: the profile or model and thinking the user named over the project's
/// defaults.
fn resolve_choice(settings: &StartSettings, defaults: &super::SessionDefaults) -> Result<ModelChoice, StartRefusal> {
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
    Ok(match settings.thinking {
        Some(thinking) => ModelChoice {
            thinking: Some(thinking),
            ..choice
        },
        None => choice,
    })
}

/// The sessions of `pool` among `entries` that count as working. `pool_of` gives each project's pool.
fn working_in(
    entries: &[SessionEntry],
    pool: &CapPool,
    mut pool_of: impl FnMut(&Path) -> CapPool,
) -> Vec<WorkingSession> {
    let mut pools: BTreeMap<PathBuf, CapPool> = BTreeMap::new();
    entries
        .iter()
        .filter(|entry| counts_as_working(&entry.state))
        .filter_map(|entry| Some((entry, entry.project_folder()?)))
        .filter(|(_, project)| {
            let of = pools.entry(project.to_path_buf()).or_insert_with(|| pool_of(project));
            of == pool
        })
        .map(|(entry, project)| WorkingSession {
            session: entry.key,
            title: entry.title.clone(),
            project: project.to_path_buf(),
            item: entry.item.as_ref().and_then(|item| item.reference.clone()),
        })
        .collect()
}

/// The starters the user allowed to start sessions until the daemon restarts ("Allow for this chat" or "for this
/// session").
#[derive(Debug, Default)]
pub struct Grants {
    allowed: std::sync::Mutex<BTreeSet<Starter>>,
    /// Held by an agent's start from its last check of the cap until its session or chat exists, so parallel starts
    /// can't all pass the same check.
    creating: tokio::sync::Mutex<()>,
}

impl Grants {
    pub fn allow(&self, starter: Starter) {
        lock(&self.allowed).insert(starter);
    }

    pub fn allowed(&self, starter: Starter) -> bool {
        lock(&self.allowed).contains(&starter)
    }
}

impl Daemon {
    /// The agent session `session` is, when it may start sessions: a project's or a parent's chat, or a standalone
    /// session (a thread, or a session in a worker).
    pub fn starter_of(&self, session: SessionKey) -> Result<StartingAgent, StartRefusal> {
        let record = self.records.get(session).ok_or(StartRefusal::NotAStarter)?;
        match record.kind() {
            session::SessionKind::Thread | session::SessionKind::Session => Ok(StartingAgent {
                starter: Starter::Session { session },
                project_id: self
                    .agents_project(&record)
                    .map_err(RouteError::from)?
                    .map(|project| project.id),
                place: self.record_source(&record).map_err(RouteError::from)?,
                project: record.project,
            }),
            session::SessionKind::Chat => {
                let chat = self.chat_of_session(session).map_err(|_| StartRefusal::NotAStarter)?;
                let project = match chat.subject {
                    ChatSubject::Project { project } | ChatSubject::Parent { project, .. } => project,
                    ChatSubject::App | ChatSubject::Scope { .. } => return Err(StartRefusal::NotAStarter),
                };
                Ok(StartingAgent {
                    starter: Starter::Chat { chat: chat.id },
                    project_id: Some(project.id),
                    place: self.chat_source(&project).map_err(RouteError::from)?,
                    project: project.path,
                })
            }
        }
    }

    /// What `[sessions.permissions]` says about `permission` in `project`, under the user's trust.
    pub fn session_permission(&self, project: &Path, permission: SessionPermission) -> Result<PermissionMode, String> {
        let sessions = self.project_config(project)?.sessions.map_err(|e| e.to_string())?;
        Ok(sessions.permissions.get(permission))
    }

    /// The per-starter answers ("for this chat", "for this session").
    pub fn start_grants(&self) -> &Grants {
        &self.session_starts
    }

    /// Resolves and checks a start: the work, the settings, the placement, and the cap on working sessions. Nothing is
    /// created.
    pub async fn plan_start(
        self: &Arc<Self>,
        agent: &StartingAgent,
        request: StartRequest,
    ) -> Result<PlannedStart, StartRefusal> {
        let project = agent.project.clone();
        let defaults = self.session_defaults(&project)?;
        let choice = resolve_choice(&request.settings, &defaults)?;
        let (what, text, title, checkout) = match request.work.clone() {
            StartWork::Prompt { text, title } => {
                if request.instructions.is_some() {
                    return Err(StartRefusal::InstructionsWithPrompt);
                }
                (Planned::Prompt, text, title, defaults.checkout.clone())
            }
            StartWork::Item { item } => {
                let FoundItem { item, prompt, start } = {
                    let found = self.find_item(agent, &item).await;
                    agent.place.confirm().map_err(RouteError::from)?;
                    found?
                };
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
                let what = match start {
                    ItemStart::ParentChat { kind } => Planned::Parent {
                        parent: ParentItem { item, kind },
                    },
                    ItemStart::Session => Planned::Task { item },
                };
                (what, text, None, checkout)
            }
        };
        let gates = self.start_gates(agent, &what, request.settings.gates, defaults.gates);
        let planned = PlannedStart {
            starter: agent.starter,
            project,
            what,
            text,
            title,
            checkout,
            choice,
            gates,
            default_gates: defaults.gates,
            settings: request.settings,
        };
        self.check_cap(&planned.project)?;
        Ok(planned)
    }

    /// The gates `agent`'s start of `what` gives: the ones the user `named` over the project's `defaults`, or a
    /// parent's (`parent_gates`).
    fn start_gates(&self, agent: &StartingAgent, what: &Planned, named: GateChoice, defaults: Gates) -> Gates {
        match what {
            Planned::Task { .. } | Planned::Prompt => named.over(defaults),
            Planned::Parent { parent } => {
                let chat = self.parent_chat(agent, &parent.item).unwrap_or_else(|e| {
                    crate::log!("chat for {}: can't read its gates: {e}", parent.item.id);
                    None
                });
                parent_gates(chat.as_ref(), named, defaults)
            }
        }
    }

    /// The chat of the parent `item` of `agent`'s project, when it has one.
    fn parent_chat(&self, agent: &StartingAgent, item: &TrackerItem) -> Result<Option<Chat>, crate::state::StateError> {
        let Some(project) = agent.project_id else {
            return Ok(None);
        };
        let subject = ChatSubject::Parent {
            project,
            item: item.clone(),
        };
        let state = lock(&self.state);
        match state.chat_about(&subject)? {
            Some(chat) => state.chat(chat),
            None => Ok(None),
        }
    }

    /// Refuses a start in `project` while its pool's working sessions reach its `max_working`.
    fn check_cap(&self, project: &Path) -> Result<(), StartRefusal> {
        let cap = self.working_cap(project);
        let entries = self.all_session_entries();
        let working = working_in(&entries, &cap.pool, |project| self.working_cap(project).pool);
        match working.len() >= cap.max as usize {
            true => Err(StartRefusal::LimitReached {
                max_working: cap.max,
                pool: cap.pool,
                working,
            }),
            false => Ok(()),
        }
    }

    /// Runs `start`, an agent's, unless `project`'s pool is full: under the start lock, as `make_start` creates.
    pub(super) async fn under_cap<T>(&self, project: &Path, start: impl FnOnce() -> T) -> Result<T, StartRefusal> {
        let _creating = self.session_starts.creating.lock().await;
        self.check_cap(project)?;
        Ok(start())
    }

    /// `project`'s cap: its configuration's, else the default in the global pool, so a project whose files can't be read
    /// (or gone) still counts somewhere.
    fn working_cap(&self, project: &Path) -> WorkingCap {
        self.project_config(project)
            .ok()
            .and_then(|config| config.working_cap.ok())
            .unwrap_or(WorkingCap {
                max: DEFAULT_MAX_WORKING,
                pool: CapPool::Global,
            })
    }

    /// The item `reference` names in `project`: the relations' record first (its first prompt from the recorded kind),
    /// or for a planned Task that has none yet, what its own server says), else the tracker's search, as the apps' tracker step
    /// finds it: the only search an agent's start makes.
    async fn find_item(&self, agent: &StartingAgent, reference: &str) -> Result<FoundItem, StartRefusal> {
        let project = agent.project.as_path();
        let not_found = |message: String| StartRefusal::ItemNotFound {
            reference: reference.to_string(),
            message,
        };
        // An item's ID says which server it's on, so that one alone is asked for it.
        let id = crate::relations::TrackerItemId::parse(reference.trim());
        let canonical = id.as_ref().map(ToString::to_string);
        let wanted = canonical.as_deref().unwrap_or(reference.trim());
        let recorded = lock(&self.state).workflow_entity_item(project, wanted);
        let known = match recorded {
            Ok(Some((item, Some(kind)))) => {
                // One that can't be read loads them, and the session says what's wrong.
                let workflows = crate::config::resolve_workflows(&agent.place.workspace(), &self.config().paths)
                    .unwrap_or(crate::config::Workflows::On { merge_queue: true });
                return Ok(FoundItem::recorded(item, kind, &workflows));
            }
            Ok(Some((item, None))) => Some(item),
            Ok(None) => id.map(|id| TrackerItem {
                id,
                reference: None,
                title: wanted.to_string(),
                url: None,
            }),
            // It may be recorded, on one server: asking every role for its reference would tell the others.
            Err(e) => {
                crate::log!("relations: can't look {reference} up in {}: {e}", project.display());
                return Err(not_found(format!("what Piton recorded of it can't be read: {e}")));
            }
        };
        // A reference alone is asked of every role, and could name another server's work: a known item is asked for as itself.
        let listing = match &known {
            Some(item) => self.tracker_item(&agent.place, item).await,
            None => self.tracker_search(&agent.place, wanted).await,
        };
        match listing {
            Ok(Listing::Ready { items, .. }) => {
                let found = items.into_iter().find(|item| match &known {
                    Some(known) => item.id == known.id,
                    None => item.reference.as_deref() == Some(wanted) || item.url == wanted,
                });
                match found {
                    Some(found) => Ok(FoundItem {
                        start: self.found_item_start(project, &found),
                        item: TrackerItem {
                            id: found.id,
                            reference: found.reference,
                            title: found.title,
                            url: Some(found.url),
                        },
                        prompt: found.prompt,
                    }),
                    None => Err(not_found("the tracker didn't find it".into())),
                }
            }
            Ok(Listing::WorkflowsOff { .. }) => Err(not_found("the project doesn't use workflows".into())),
            Ok(Listing::NoTracker(_)) => Err(not_found("the project has no tracker".into())),
            Err(e) => Err(not_found(e.to_string())),
        }
    }

    /// Creates `agent`'s planned start through the creation route, as the starter's. The cap is checked again first, under the
    /// start lock held until the session or chat exists: the user's answer may have taken a while, and parallel starts
    /// must not all pass one check. So is what a Task's item starts, by the relations' record alone: the tracker isn't
    /// asked again.
    pub async fn make_start(
        self: &Arc<Self>,
        agent: &StartingAgent,
        planned: PlannedStart,
    ) -> Result<Started, StartRefusal> {
        let _creating = self.session_starts.creating.lock().await;
        agent.place.confirm().map_err(RouteError::from)?;
        self.check_cap(&planned.project)?;
        let caller = Caller::Agent {
            starter: planned.starter,
        };
        let what = planned.what.recheck(|item| self.recorded_kind(&planned.project, item));
        // Decided again: the work may have become a parent's, or the user changed its chat's gates, since the question.
        let gates = self.start_gates(agent, &what, planned.settings.gates, planned.default_gates);
        match what {
            Planned::Parent { parent } => {
                let models = planned.settings.chat_models(&planned.choice);
                let chat = self
                    .start_parent(
                        agent,
                        parent,
                        planned.text,
                        planned.choice,
                        models,
                        gates,
                        planned.starter.into(),
                    )
                    .await?;
                // A chat that started it is its parent when it's a manager and its item has no parent of its own
                // (`messages_parent_of`). A session is no chat: it keeps nothing.
                match planned.starter {
                    Starter::Chat { chat: by } => {
                        if let Err(e) = lock(&self.state).set_chat_started_by(chat, by) {
                            crate::log!("chat {chat}: can't record that chat {by} started it: {e}");
                        }
                    }
                    Starter::Session { .. } => {}
                }
                Ok(Started::Chat { chat })
            }
            Planned::Task { item } => {
                self.create_start(
                    agent,
                    planned.checkout,
                    Some(item),
                    planned.choice,
                    gates,
                    planned.text,
                    None,
                    caller,
                )
                .await
            }
            Planned::Prompt => {
                self.create_start(
                    agent,
                    planned.checkout,
                    None,
                    planned.choice,
                    gates,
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
        agent: &StartingAgent,
        checkout: NewCheckout,
        item: Option<TrackerItem>,
        choice: ModelChoice,
        gates: session::gates::Gates,
        text: String,
        title: Option<String>,
        caller: Caller,
    ) -> Result<Started, StartRefusal> {
        let runtime = self.session_defaults(&agent.project)?.runtime;
        let target = TargetRequest::NewSession {
            project: session::DraftProject::at(&agent.project),
            checkout: Some(checkout),
            runtime: Some(runtime),
            item,
            choice: Some(Box::new(choice)),
            gates: Some(gates),
        };
        // Planned as a session of its own (`Planned::Task`, `Planned::Prompt`): the route doesn't ask again.
        let created = self
            .create_own_session(
                CreateRequest::Direct {
                    target: Box::new(target),
                    text: session::message_text::MessageText::read(&text),
                    title,
                },
                caller,
                Some(&agent.place),
            )
            .await?;
        Ok(match created {
            OwnSession::Created(entry) => Started::Session { session: entry },
            OwnSession::TrustNeeded(_) => Started::TrustNeeded,
        })
    }

    /// An Epic's or a parent Task's item: its chat starts with the first prompt. A chat with no session yet takes the
    /// chosen gates as its own, `choice` for its first session, and `models` from then on; one already in use keeps its
    /// own.
    #[allow(clippy::too_many_arguments)]
    async fn start_parent(
        self: &Arc<Self>,
        agent: &StartingAgent,
        parent: ParentItem,
        text: String,
        choice: ModelChoice,
        models: ChatModels,
        gates: session::gates::Gates,
        by: session::StartedBy,
    ) -> Result<ChatId, StartRefusal> {
        let project = agent.project.as_path();
        let unused = match self.parent_chat(agent, &parent.item) {
            Ok(chat) => !chat.is_some_and(|chat| chat.used()),
            Err(_) => false,
        };
        let first = unused.then_some(choice);
        let chat = self
            .start_in_parent_chat(
                project,
                agent.project_id,
                &agent.place,
                parent,
                session::message_text::MessageText::read(&text),
                None,
                first,
                by,
            )
            .await?;
        if unused && let Err(e) = lock(&self.state).set_chat_gates(chat, gates) {
            crate::log!("chat {chat}: can't keep the gates it was started with: {e}");
        }
        // Its next sessions run with the models the user named, as its gates stay, or follow the default.
        if unused && let Err(e) = self.keep_chat_models(chat, &models) {
            crate::log!("chat {chat}: can't keep the models it was started with: {e}");
        }
        Ok(chat)
    }

    /// The project's configuration under the user's trust.
    pub(super) fn project_config(&self, project: &Path) -> Result<crate::config::Resolved, String> {
        self.place_config(&self.project_source(project).map_err(|e| e.to_string())?)
    }

    /// [`Daemon::project_config`] of the project at `place`.
    pub(super) fn place_config(
        &self,
        place: &crate::project::place::CheckoutPlace,
    ) -> Result<crate::config::Resolved, String> {
        let workspace = place.workspace();
        let trust = self.place_trust(place).map_err(|e| e.to_string())?;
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
    use crate::relations::ParentKind;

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
                reviewers: Reviewer::Follow {
                    thinking: Some(ThinkingLevel::Xhigh),
                }
                .into(),
                ..ModelChoice::default()
            },
            profiles: [("deep".to_string(), deep.clone())].into(),
            ..Default::default()
        };
        let resolve = |settings: StartSettings| resolve_choice(&settings, &defaults);

        assert_eq!(resolve(StartSettings::default()).unwrap(), defaults.choice);

        let choice = resolve(StartSettings {
            profile: Some("deep".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(choice, deep, "a profile is a whole selection");

        let choice = resolve(StartSettings {
            model: Some("openai/gpt".into()),
            thinking: Some(ThinkingLevel::Low),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(choice.thinking, Some(ThinkingLevel::Low));
        assert_eq!(
            choice.reviewers, defaults.choice.reviewers,
            "the rest stays the project's"
        );
        assert!(matches!(choice.model.as_deref(), Some(ModelSelection::Pattern(_))));

        // A parent's chat started this way: its own models only when the user named a part of them.
        assert_eq!(StartSettings::default().chat_models(&deep), ChatModels::Default);
        let gated = StartSettings {
            gates: GateChoice {
                plan: Some(true),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(gated.chat_models(&deep), ChatModels::Default);
        let named = StartSettings {
            thinking: Some(ThinkingLevel::High),
            ..Default::default()
        };
        assert_eq!(named.chat_models(&deep), ChatModels::Own { choice: deep.clone() });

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

    /// A parent's ship waits under a default that turns it off, until the user turns it off for that parent: in its chat,
    /// kept by a start that names no gates, or by naming it. A used chat keeps its gates whatever the start names.
    #[test]
    fn a_start_never_turns_a_parent_s_ship_off_by_default() {
        let gates = |plan, submit, ship| Gates { plan, submit, ship };
        let defaults = gates(true, false, false);
        let none = GateChoice::default();
        let ship = |ship| GateChoice {
            ship: Some(ship),
            ..Default::default()
        };
        assert_eq!(none.over(defaults), defaults, "a Task's are the project's");
        assert_eq!(ship(true).over(defaults), gates(true, false, true));

        let chat = |own, session| Chat {
            id: 1,
            subject: ChatSubject::Parent {
                project: crate::chat::tests::project(1, "/p"),
                item: TrackerItem {
                    id: "github:o/r#10".parse().unwrap(),
                    reference: Some("#10".into()),
                    title: "Epic 10".into(),
                    url: None,
                },
            },
            created_at: 0,
            session,
            chain: Vec::new(),
            place: crate::chat::Place::Listed,
            parent_kind: None,
            gates: own,
            models: Default::default(),
        };
        let waits = gates(true, false, true);
        for unused in [None, Some(chat(None, None))] {
            assert_eq!(parent_gates(unused.as_ref(), none, defaults), waits);
            assert_eq!(parent_gates(unused.as_ref(), ship(false), defaults), defaults);
        }
        let own = gates(false, true, false);
        let set = chat(Some(own), None);
        assert_eq!(parent_gates(Some(&set), none, defaults), own);
        assert_eq!(parent_gates(Some(&set), ship(true), defaults), gates(false, true, true));
        assert_eq!(parent_gates(Some(&chat(Some(own), Some(7))), ship(true), defaults), own);
        assert_eq!(parent_gates(Some(&chat(None, Some(7))), ship(false), defaults), waits);
    }

    fn record(key: SessionKey, project: &str, placement: session::Placement) -> session::Record {
        session::Record {
            key,
            owner: Default::default(),
            project: project.into(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: Some(format!("s{key}")),
            item: Some(TrackerItem {
                id: format!("github:o/r#{key}").parse().unwrap(),
                reference: Some(format!("#{key}")),
                title: "t".into(),
                url: None,
            }),
            placement,
            created_at: 0,
            updated_at: 0,
            message_at: None,
            model: None,
        }
    }

    fn at_source(lifecycle: session::Lifecycle) -> session::Placement {
        session::Placement::Source { lifecycle }
    }

    fn stopped() -> session::Placement {
        at_source(session::Lifecycle::Stopped { file: "/f".into() })
    }

    fn entry(key: SessionKey, project: &str, state: ListedState) -> SessionEntry {
        SessionEntry {
            state,
            ..SessionEntry::of(&record(key, project, stopped()), None, None).unwrap()
        }
    }

    /// A listed state as the list builds it from `placement`.
    fn listed(placement: session::Placement) -> ListedState {
        SessionEntry::of(&record(1, "/p", placement), None, None).unwrap().state
    }

    fn live(status: SessionStatus) -> ListedState {
        ListedState::Live {
            live: session::LiveState {
                status,
                active_at: 0,
                clients: 0,
                pid: None,
                pi_id: None,
                pi_file: None,
            },
        }
    }

    /// Working and creating sessions count; idle ones, ones waiting for the user, stopping, stopped, and failed don't.
    #[test]
    fn only_working_and_creating_sessions_count() {
        use session::{Lifecycle, Run, Step, StepError};
        let creating = listed(at_source(Lifecycle::Creating {
            run: Run::first(Default::default()),
            step: Step::Launch,
        }));
        let failed = listed(at_source(Lifecycle::Failed {
            run: Run::first(Default::default()),
            step: Step::Launch,
            error: StepError::launch("x"),
        }));
        for (state, counts) in [
            (creating, true),
            (live(SessionStatus::Working), true),
            (live(SessionStatus::Idle), false),
            (live(SessionStatus::NeedsInput), false),
            (live(SessionStatus::Stopping), false),
            (listed(stopped()), false),
            (failed, false),
        ] {
            assert_eq!(counts_as_working(&state), counts, "{state:?}");
        }
    }

    /// A pool counts only its own projects' working sessions, and names each.
    #[test]
    fn a_pool_counts_its_own_projects() {
        let work = CapPool::Folder { path: "/u/work".into() };
        let pool_of = |project: &Path| match project.starts_with("/u/work") {
            true => work.clone(),
            false => CapPool::Global,
        };
        let entries = [
            entry(1, "/u/work/app", live(SessionStatus::Working)),
            entry(2, "/u/work/api", live(SessionStatus::Working)),
            entry(3, "/u/work/api", live(SessionStatus::Idle)),
            entry(4, "/u/me/notes", live(SessionStatus::Working)),
        ];
        let at_work = working_in(&entries, &work, pool_of);
        assert_eq!(at_work.iter().map(|w| w.session).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(at_work[0].item.as_deref(), Some("#1"));
        assert_eq!(at_work[0].project, PathBuf::from("/u/work/app"));
        let global = working_in(&entries, &CapPool::Global, pool_of);
        assert_eq!(global.iter().map(|w| w.session).collect::<Vec<_>>(), vec![4]);
    }

    /// The refusal carries the cap, the pool, and the working sessions; its text names them for the agent.
    #[test]
    fn the_refusal_names_the_pool_and_its_sessions() {
        let refusal = StartRefusal::LimitReached {
            max_working: 2,
            pool: CapPool::Folder { path: "/u/work".into() },
            working: vec![WorkingSession {
                session: 7,
                title: None,
                project: "/u/work/app".into(),
                item: Some("#7".into()),
            }],
        };
        assert_eq!(
            refusal.to_string(),
            "1 sessions are working in /u/work (max 2); start more when some finish"
        );
        assert_eq!(
            serde_json::to_value(&refusal).unwrap(),
            serde_json::json!({
                "kind": "limit_reached",
                "max_working": 2,
                "pool": {"kind": "folder", "path": "/u/work"},
                "working": [{"session": 7, "project": "/u/work/app", "item": "#7"}],
            })
        );
    }

    #[test]
    fn the_question_names_the_work_its_place_and_settings() {
        let planned = PlannedStart {
            starter: Starter::Chat { chat: 1 },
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
            default_gates: Default::default(),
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

    /// Recorded work starts with its command only where the workflows can work on it.
    #[test]
    fn recorded_work_starts_as_a_listed_item_does() {
        let prompt = |id: &str, workflows| {
            let item = TrackerItem {
                id: id.parse().unwrap(),
                reference: Some("#12".into()),
                title: "Fix login".into(),
                url: None,
            };
            FoundItem::recorded(item, WorkflowEntityKind::Task, &workflows).prompt
        };
        let on = || crate::config::Workflows::On { merge_queue: true };
        let off = crate::config::Workflows::Off { path: "/g".into() };
        assert_eq!(prompt("github:o/app#12", on()), "/task #12 Fix login ");
        assert_eq!(prompt("github:o/app#12", off), "#12 Fix login ");
        assert_eq!(prompt("github:ghe.acme.com/o/app#12", on()), "#12 Fix login ");
    }

    /// A Task that became a parent after it was planned starts its chat; anything else starts as planned.
    #[test]
    fn a_planned_task_recorded_as_a_parent_since_starts_its_chat() {
        let item = TrackerItem {
            id: "github:o/app#12".parse().unwrap(),
            reference: Some("#12".into()),
            title: "Fix login".into(),
            url: None,
        };
        let task = || Planned::Task { item: item.clone() };
        assert!(matches!(
            task().recheck(|_| Some(WorkflowEntityKind::ParentTask)),
            Planned::Parent { parent } if parent == ParentItem { item: item.clone(), kind: ParentKind::Task }
        ));
        assert!(matches!(
            task().recheck(|_| Some(WorkflowEntityKind::Task)),
            Planned::Task { .. }
        ));
        assert!(matches!(task().recheck(|_| None), Planned::Task { .. }));
        assert!(matches!(Planned::Prompt.recheck(|_| None), Planned::Prompt));
    }

    /// A grant is its starter's: a chat's doesn't cover a session with the same number, nor another chat.
    #[test]
    fn grants_last_for_their_starter() {
        let grants = Grants::default();
        let chat = Starter::Chat { chat: 3 };
        assert!(!grants.allowed(chat));
        grants.allow(chat);
        assert!(grants.allowed(chat));
        assert!(!grants.allowed(Starter::Chat { chat: 4 }));
        assert!(!grants.allowed(Starter::Session { session: 3 }));
    }
}
