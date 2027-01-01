//! A project's tracker, read for the apps' creation route: its open items (not Done or Canceled) that no worker of the
//! project is for yet, as one list per request (the first ones by Priority, or the most recently created) or a search.
//! The tracker's server selects, sorts, and limits: each request is one round trip returning one page per list it asks
//! for, never a full read. Read fresh on each request, with the credential the tracker's MCP registration names
//! ([`credential`]), from the GitHub Project ([`github`]) or Linear team ([`linear`]) of the workspace's nearest
//! `[tracker]`, as long as the workspace uses workflows, and from its `[forge]`, which needs neither.
//!
//! [`target`] is the only place that makes a connection. It goes to github.com, Linear, or a server the user agreed to
//! (`crate::agreements`); before that agreement the credential isn't even looked for.
//!
//! The credential's value is kept only in the daemon's memory ([`tokens`]): it's never stored, logged, or part of an error
//! or reply. A request that had to read one starts its checks over, so each token is used right after all of them.

mod blocking;
pub mod connection;
mod credential;
mod forge;
mod github;
mod http;
mod linear;
pub mod live;
pub mod publish;
mod query;
mod rank;
mod tokens;

use std::{path::PathBuf, sync::Arc};

use serde::Serialize;

pub use self::{credential::CredentialError, tokens::Tokens};
use self::{
    credential::{Access, Found},
    tokens::Token,
};
use crate::{
    address::{self, Named, Scheme, Server},
    agreements::{
        self, Agreed, NotAgreed, Service, Standing, Subject,
        remotes::{Remotes, RemotesError},
    },
    config::{
        ConfigError, Resolved, ResolvedMcp, Role, RoleOff, Workflows,
        tables::{
            forge::{ForgeProvider, GitHubForge},
            integration::GitHubHost,
            shipping::Shipping,
            sync::SyncSettings,
            tracker::{GitHubTracker, StatusValues, TrackerProvider},
        },
    },
    launch::{fnox::Clear, fnox_daemon::Cache},
    project::{identity::ProjectId, place::CheckoutPlace},
    relations::TrackerItemId,
};

/// How many items each list holds.
pub const LIST_LIMIT: usize = 10;
/// How many items a search returns.
pub const SEARCH_LIMIT: usize = 20;

/// What the creation route gets from a workspace's tracker and forge, for a list or a search. Serialized with
/// `state`: `workflows_off` (with the file that turned them off), `no_tracker` (neither role is on; `reason` is the
/// tracker's: `absent`, or `disabled` with its `path`), or `ready` with the tracker's provider (absent with only a
/// forge), the items (the tracker's, then the forge's incoming pull requests), and the roles that failed, each read on
/// its own.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Listing {
    WorkflowsOff {
        path: PathBuf,
    },
    NoTracker(RoleOff),
    Ready {
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<Provider>,
        items: Vec<Item>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        problems: Vec<RoleProblem>,
    },
}

/// A role that couldn't be read while the other one was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleProblem {
    pub role: ListedRole,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedRole {
    Tracker,
    Forge,
}

/// Which list: the apps show each as a tab and ask for it when the tab opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum List {
    /// By Priority (unset last), then the tracker's manual order.
    Priority,
    /// Newest first.
    Recent,
}

/// How long each step of a request took, for the daemon's log. A step that didn't run is none.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    /// Configuration and trust.
    pub config: Option<std::time::Duration>,
    /// The project's workers' items.
    pub workers: Option<std::time::Duration>,
    /// The credential: fnox's rules and `fnox get`, or the session's environment.
    pub credential: Option<std::time::Duration>,
    /// The tracker's round trips.
    pub tracker: Option<std::time::Duration>,
}

impl std::fmt::Display for Timings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let steps = [
            ("config", self.config),
            ("workers", self.workers),
            ("credential", self.credential),
            ("tracker", self.tracker),
        ];
        let shown: Vec<String> = steps
            .iter()
            .filter_map(|(name, d)| d.map(|d| format!("{name} {}ms", d.as_millis())))
            .collect();
        f.write_str(&shown.join(", "))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Github,
    Linear,
}

/// One open item: a GitHub issue, or a Linear issue or Project.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    /// Stable identity, in its canonical form: the one a draft, a session, and a worker's `item_id` name the item by.
    pub id: TrackerItemId,
    /// `#12` or `ENG-12`; none for a Linear Project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub url: String,
    pub kind: ItemKind,
    pub status: Status,
    /// The configured Priority option (GitHub), or Linear's own priority name; none when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// ISO 8601, UTC, as the tracker reports it.
    pub created_at: String,
    /// The first prompt starting work on it begins with ([`FirstPrompt`]).
    pub prompt: String,
    /// The project's worker for it, when it has one: only an exact lookup (a reference, a link) lists such an item;
    /// the lists and text searches leave it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<PathBuf>,
    /// Its page on the configured GitHub Project board, when it's on the board: read with the item, so a client shows
    /// it without asking again. None for a Linear item (its `url` is its only page).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_url: Option<String>,
}

/// The board page of a GitHub Project item: the Project with the item's pane open.
pub fn board_url(host: &GitHubHost, project: &crate::config::tables::tracker::GitHubProject, item_id: u64) -> String {
    let owner = match project.owner_type {
        crate::config::tables::tracker::OwnerType::User => "users",
        crate::config::tables::tracker::OwnerType::Org => "orgs",
    };
    format!(
        "https://{host}/{owner}/{}/projects/{}?pane=issue&itemId={item_id}",
        project.owner.as_str(),
        project.number
    )
}

/// What starting the item would make: an Epic, a Task (with its parent), an incoming pull request's review, or, on a
/// tracker with no Epic Kind label, top-level work that can't be told apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemKind {
    Epic,
    Task { parent: Parent },
    PullRequest,
    Unclassified,
}

/// The first prompt that starts work on an item: its workflow command, its reference, and its title, with a trailing
/// space for anything the user adds. An unclassified item gets no command: the agent reads it and picks the workflow.
/// The one rule for every client (Neovim's queue moves onto it with #475).
fn prompt_for(kind: &ItemKind, reference: Option<&str>, title: &str) -> String {
    let subject = match reference {
        Some(reference) => format!("{reference} {title}"),
        None => title.to_string(),
    };
    match kind {
        ItemKind::Epic => format!("/epic {subject} "),
        ItemKind::Task { .. } => format!("/task {subject} "),
        ItemKind::PullRequest => format!("/pr {subject} "),
        ItemKind::Unclassified => format!("{subject} "),
    }
}

/// Whether the workflows can work on a role's items: what an item's first prompt starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstPrompt {
    /// Its workflow command ([`prompt_for`]).
    Command,
    /// No command: the project doesn't use workflows, or the item is on a server their tools can't reach yet.
    Plain,
}

impl FirstPrompt {
    /// `reached`: whether the workflows' tools reach the item's server ([`TrackerItemId::workflows_reach`]).
    fn of(workflows: &Workflows, reached: bool) -> Self {
        match (workflows, reached) {
            (Workflows::On { .. }, true) => FirstPrompt::Command,
            (Workflows::On { .. }, false) | (Workflows::Off { .. }, _) => FirstPrompt::Plain,
        }
    }

    fn on(self, items: Vec<Item>) -> Vec<Item> {
        match self {
            FirstPrompt::Command => items,
            FirstPrompt::Plain => items
                .into_iter()
                .map(|item| Item {
                    prompt: plain_prompt(item.reference.as_deref(), &item.title),
                    ..item
                })
                .collect(),
        }
    }
}

/// The first prompt of an item Piton knows without asking its tracker, decided as a listed one's is.
pub fn first_prompt(
    workflows: &Workflows,
    id: &TrackerItemId,
    kind: &ItemKind,
    reference: Option<&str>,
    title: &str,
) -> String {
    match FirstPrompt::of(workflows, id.workflows_reach()) {
        FirstPrompt::Command => prompt_for(kind, reference, title),
        FirstPrompt::Plain => plain_prompt(reference, title),
    }
}

/// A first prompt without a command: the agent reads the item and decides.
fn plain_prompt(reference: Option<&str>, title: &str) -> String {
    prompt_for(&ItemKind::Unclassified, reference, title)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Parent {
    Epic {
        #[serde(skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        title: String,
    },
    None,
}

/// An item's Status. Serialized with `state`: `set` with the tracker's own `name` and the open `lifecycle` value it
/// maps to in the configuration (absent when it maps to none), or `unset` (a GitHub Project item with no Status).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Set {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        lifecycle: Option<OpenLifecycle>,
    },
    Unset,
}

/// The lifecycle values an open item can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenLifecycle {
    Backlog,
    Todo,
    InProgress,
    InReview,
}

/// Where a Status name stands in the configured lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Open(OpenLifecycle),
    Closed,
    /// A Status the configuration doesn't name: open, unless the tracker's own state says it's closed.
    Unmapped,
}

impl Lifecycle {
    fn of(name: &str, values: &StatusValues) -> Self {
        let is = |value: &crate::config::tables::integration::Text| value.as_str() == name;
        if is(&values.done) || is(&values.canceled) {
            Lifecycle::Closed
        } else if is(&values.backlog) {
            Lifecycle::Open(OpenLifecycle::Backlog)
        } else if is(&values.todo) {
            Lifecycle::Open(OpenLifecycle::Todo)
        } else if is(&values.in_progress) {
            Lifecycle::Open(OpenLifecycle::InProgress)
        } else if is(&values.in_review) {
            Lifecycle::Open(OpenLifecycle::InReview)
        } else {
            Lifecycle::Unmapped
        }
    }

    /// The item's status, or none when it's closed.
    fn status(name: &str, values: &StatusValues) -> Option<Status> {
        match Lifecycle::of(name, values) {
            Lifecycle::Closed => None,
            Lifecycle::Open(lifecycle) => Some(Status::Set {
                name: name.to_string(),
                lifecycle: Some(lifecycle),
            }),
            Lifecycle::Unmapped => Some(Status::Set {
                name: name.to_string(),
                lifecycle: None,
            }),
        }
    }
}

/// Why a workspace's tracker couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum TrackerError {
    #[error(transparent)]
    Workspace(#[from] crate::launch::LaunchError),
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Http(#[from] http::HttpError),
    #[error(transparent)]
    NotAgreed(#[from] NotAgreed),
    #[error(transparent)]
    Remotes(#[from] RemotesError),
    #[error("can't read what you agreed to: {0}")]
    Agreements(#[from] crate::state::StateError),
    #[error("{0}")]
    NotFound(String),
    #[error(
        "the project's settings, or what you answered about them, kept changing while its token was read; try again"
    )]
    KeepsChanging,
}

/// What reading a tracker needs from the daemon.
pub struct Context<'a> {
    pub config: &'a crate::config::DaemonConfig,
    pub integrations: &'a crate::integrations::Integrations,
    /// The daemon's base environment: what a launch's environment starts from.
    pub base_env: &'a crate::launch::Env,
    /// The user's trust in the settings files of a place, for the very repository it was found with. No program of the
    /// project runs for it.
    pub trust: &'a (
            dyn Fn(
        &crate::project::place::CheckoutPlace,
    ) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError>
                + Send
                + Sync
        ),
    /// The workers the daemon recorded for a place's project: which items already have one.
    pub workers: &'a (dyn Fn(&CheckoutPlace) -> Vec<crate::relations::WorkerRow> + Send + Sync),
    /// What the user said to a subject of a place's project.
    pub standing: &'a (dyn Fn(&CheckoutPlace, &Subject) -> Result<Standing, TrackerError> + Send + Sync),
    /// What a launch in a place follows, a repository's fnox files included, from the trust in its settings files as it was
    /// read: for a session's own credential only, since fnox runs there to tell.
    pub launch_trust: &'a (
            dyn Fn(
        &CheckoutPlace,
        crate::trust::WorkspaceTrust,
    ) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError>
                + Send
                + Sync
        ),
    /// A place's project, by its number.
    pub project: &'a (dyn Fn(&CheckoutPlace) -> Result<Option<ProjectId>, crate::launch::LaunchError> + Send + Sync),
    /// The tokens the daemon keeps.
    pub tokens: &'a Tokens,
}

/// What a request reads from its workspace: nothing to read, or the roles that are on, each with its credential (or
/// why it can't be read).
enum Target {
    WorkflowsOff(PathBuf),
    NoTracker(RoleOff),
    Roles(Box<Roles>),
}

/// The roles that are on, each ready to read or why it can't be, and the project's workers' items.
struct Roles {
    tracker: Option<Result<Connection, TrackerError>>,
    forge: Option<Result<ForgeConnection, TrackerError>>,
    configured: Configured,
    workers: Vec<crate::project::WorkerItem>,
}

/// What the project's files set up, whether or not it can be read: it decides which server may hear of what the user looks
/// for. A connection that failed can't say what it was for.
#[derive(Default)]
struct Configured {
    tracker: Option<TrackerProvider>,
    forge: Option<GitHubForge>,
}

/// The roles that may be asked about something.
#[derive(Clone, Copy)]
struct Asked {
    tracker: bool,
    forge: bool,
}

impl Configured {
    fn of(resolved: &crate::config::Resolved) -> Self {
        let tracker = match &resolved.tracker {
            Ok(Role::On { config, .. }) => Some(config.clone()),
            Ok(Role::Off(_)) | Err(_) => None,
        };
        let forge = match &resolved.forge {
            Ok(Role::On {
                config: ForgeProvider::GitHub(github),
                ..
            }) => Some(github.clone()),
            Ok(Role::Off(_)) | Err(_) => None,
        };
        Self { tracker, forge }
    }

    fn tracker_host(&self) -> Option<&GitHubHost> {
        match &self.tracker {
            Some(TrackerProvider::GitHub(github)) => Some(&github.host),
            Some(TrackerProvider::Linear(_)) | None => None,
        }
    }

    /// The GitHub servers whose links are links here.
    fn hosts(&self) -> Vec<GitHubHost> {
        let forge = self.forge.as_ref().map(|forge| &forge.host);
        self.tracker_host().into_iter().chain(forge).cloned().collect()
    }

    /// Who may be asked about what `link` names: the roles it can be in.
    fn for_link(&self, link: &query::Link) -> Asked {
        if let query::Link::GitHubBoardItem(item) = link {
            let board = |host: &GitHubHost| match &self.tracker {
                Some(TrackerProvider::GitHub(github)) => github.host == *host && item.on(host, &github.project),
                Some(TrackerProvider::Linear(_)) | None => false,
            };
            return Asked {
                tracker: self.tracker_host().is_some_and(board),
                forge: self.forge.as_ref().is_some_and(|forge| board(&forge.host)),
            };
        }
        Asked {
            tracker: self
                .tracker
                .as_ref()
                .is_some_and(|tracker| tracker_takes(tracker, link)),
            forge: self.forge.as_ref().is_some_and(|forge| forge_takes(forge, link)),
        }
    }

    /// Who may be asked for `text`: every role, unless it names one of the project's servers, such as a page of it that's no
    /// item. Then only the roles there, and nobody when it can't be told which.
    fn for_words(&self, text: &str) -> Result<Asked, TrackerError> {
        let tracker = match &self.tracker {
            Some(TrackerProvider::GitHub(github)) => Some(github.host.server().clone()),
            Some(TrackerProvider::Linear(_)) => Server::parse(Scheme::Https, "linear.app").ok(),
            None => None,
        };
        let forge = self.forge.as_ref().map(|forge| forge.host.server().clone());
        let servers: Vec<Server> = tracker.iter().chain(&forge).cloned().collect();
        match address::named(text, &servers) {
            Named::Nobody => Ok(Asked {
                tracker: true,
                forge: true,
            }),
            Named::One(server) => Ok(Asked {
                tracker: tracker.as_ref() == Some(server),
                forge: forge.as_ref() == Some(server),
            }),
            Named::Unclear => {
                let names: Vec<String> = servers.iter().map(Server::to_string).collect();
                Err(TrackerError::NotFound(format!(
                    "Piton can't tell which server this is about ({}), so it asked neither. Search for the words alone, or \
                     paste one item's whole https:// address",
                    names.join(" or ")
                )))
            }
        }
    }
}

/// A tracker ready to read, and the item IDs of the project's workers, which no reply lists.
struct Connection {
    prompt: FirstPrompt,
    tracker: TrackerProvider,
    client: http::Client,
    active: Vec<TrackerItemId>,
}

/// A forge ready to read, and the GitHub Project board its pull requests may be on (a GitHub tracker's, on the same
/// server): a pull request on it gets its board page.
struct ForgeConnection {
    prompt: FirstPrompt,
    /// The repository that was agreed to.
    repository: crate::relations::Repository,
    forge: GitHubForge,
    board: Option<crate::config::tables::tracker::GitHubProject>,
    client: http::Client,
}

/// The MCP server a tracker is read and written through.
fn tracker_server(tracker: &TrackerProvider) -> &str {
    match tracker {
        TrackerProvider::GitHub(github) => github.mcp_server.as_str(),
        TrackerProvider::Linear(linear) => linear.mcp_server.as_str(),
    }
}

/// The MCP servers the workspace's tracker and forge go through (their `mcp_server`), for the roles that are on: a
/// write through one of them may change its item or pull requests. Empty when neither role is on; without workflows, only
/// the forge can be.
pub fn role_servers(
    context: &Context<'_>,
    workspace: &crate::project::place::CheckoutPlace,
) -> Result<Vec<String>, TrackerError> {
    let trust = (context.trust)(workspace)?;
    let workspace = workspace.workspace();
    let resolved = crate::config::resolve(
        &workspace,
        &context.config.paths,
        crate::config::SessionRuntime::Host,
        &trust.filter(),
    )?;
    let mut servers = Vec::new();
    let tracker = match resolved.workflows? {
        Workflows::Off { .. } => Role::Off(RoleOff::Absent),
        Workflows::On { .. } => resolved.tracker?,
    };
    match tracker {
        Role::On { config, .. } => servers.push(tracker_server(&config).to_string()),
        Role::Off(_) => {}
    }
    match resolved.forge? {
        Role::On {
            config: crate::config::tables::forge::ForgeProvider::GitHub(github),
            ..
        } => servers.push(github.mcp_server.as_str().to_string()),
        Role::Off(_) => {}
    }
    servers.dedup();
    Ok(servers)
}

/// Runs `step`, adding its time to `slot`.
async fn timed<T>(slot: &mut Option<std::time::Duration>, step: impl std::future::Future<Output = T>) -> T {
    let started = std::time::Instant::now();
    let out = step.await;
    *slot = Some(slot.unwrap_or_default() + started.elapsed());
    out
}

/// How often a request starts its checks over because it had to read a token: once for each role's, and once more when
/// something changed meanwhile.
const ROUNDS: usize = 3;

/// One try of a request, over its rounds.
struct Request {
    /// Whether a secret may be one that fnox's daemon kept.
    cache: Cache,
    /// How often it waited for a read, also for one that failed: what was checked before each says nothing after it.
    waited: usize,
    /// The tokens it read itself.
    read: Vec<Arc<Token>>,
    /// Why a role can't be read, from an earlier round: it isn't tried again.
    failed: Failed,
}

#[derive(Default)]
struct Failed {
    tracker: Option<TrackerError>,
    forge: Option<TrackerError>,
}

impl Request {
    fn new(cache: Cache) -> Self {
        Self {
            cache,
            waited: 0,
            read: Vec::new(),
            failed: Failed::default(),
        }
    }
}

impl Target {
    /// What its clients send.
    fn sent(&self) -> Vec<Arc<http::Sent>> {
        match self {
            Target::WorkflowsOff(_) | Target::NoTracker(_) => Vec::new(),
            Target::Roles(roles) => {
                let tracker = roles.tracker.iter().flatten().map(|c| &c.client);
                let forge = roles.forge.iter().flatten().map(|c| &c.client);
                tracker.chain(forge).map(|client| client.sent().clone()).collect()
            }
        }
    }

    /// Why its roles can't be read.
    fn failed(self) -> Failed {
        match self {
            Target::WorkflowsOff(_) | Target::NoTracker(_) => Failed::default(),
            Target::Roles(roles) => Failed {
                tracker: roles.tracker.and_then(Result::err),
                forge: roles.forge.and_then(Result::err),
            },
        }
    }
}

/// Asking for something at `place`, a second time when a service refused a token that was kept: it's forgotten, and may have
/// been replaced. Only when nothing else went wrong with a token, so no role's is read twice (but for
/// one that another request read at the same moment). A try that was refused changed
/// nothing there.
struct Tries<'a> {
    context: &'a Context<'a>,
    place: &'a CheckoutPlace,
    request: Request,
    sent: Vec<Arc<http::Sent>>,
}

impl<'a> Tries<'a> {
    fn new(context: &'a Context<'a>, place: &'a CheckoutPlace) -> Self {
        Self {
            context,
            place,
            request: Request::new(Cache::Use),
            sent: Vec::new(),
        }
    }

    /// What there is to read, for the next try.
    async fn target(&mut self, timings: &mut Timings) -> Result<Target, TrackerError> {
        let found = target(self.context, self.place, &mut self.request, timings).await?;
        self.sent = found.sent();
        Ok(found)
    }

    /// Whether the try's answer is the one: else there's another try, past what fnox's daemon kept.
    async fn answered(&mut self) -> bool {
        let outdated = forget_refused(self.context, &self.sent, &self.request).await;
        match (self.request.cache, outdated) {
            (Cache::Use, true) => {
                self.request = Request::new(Cache::Skip);
                false
            }
            (Cache::Use, false) | (Cache::Skip, _) => true,
        }
    }
}

/// Forgets those of the `sent` tokens that this try was refused with. One that was kept from before `request` is forgotten by
/// fnox's daemon too, which would give it again. Whether another try may go better: one was kept, and no other token was
/// refused right after `request` read it, or couldn't be read.
async fn forget_refused(context: &Context<'_>, sent: &[Arc<http::Sent>], request: &Request) -> bool {
    let mut outdated = false;
    let mut all_read = request.waited == request.read.len();
    for token in sent.iter().filter(|sent| sent.is_refused()).map(|sent| &sent.token) {
        let secret = context.tokens.refused(token);
        if request.read.iter().any(|read| Arc::ptr_eq(read, token)) {
            all_read = false;
            continue;
        }
        outdated = true;
        if let Some(secret) = secret {
            crate::log!("tracker: {} was refused, and is forgotten", secret.name);
            let clear = Clear::Secrets(vec![secret.name]);
            if let Err(e) = secret.proxy.runner().clear(&clear).await {
                crate::log!("tracker: {e}");
            }
        }
    }
    outdated && all_read
}

/// A client for `access`, which `allowed` says again is allowed.
async fn connect(
    context: &Context<'_>,
    place: &CheckoutPlace,
    lookups: &credential::Lookups,
    (role, access): (ListedRole, &Access),
    request: &mut Request,
    timings: &mut Timings,
    allowed: impl Fn() -> Result<(), TrackerError>,
) -> Result<http::Client, TrackerError> {
    // What `access` was decided from, the remotes and the user's answers, was read by now.
    confirmed(place)?;
    let found = timed(
        &mut timings.credential,
        credential::resolve(context, place, lookups, role, access),
    )
    .await;
    let token = match found {
        Ok(Found::Kept(token)) => token,
        // This round doesn't count any more.
        Ok(Found::Read(token)) => {
            request.waited += 1;
            request.read.push(token.clone());
            token
        }
        Err(e) => {
            request.waited += 1;
            return Err(e.into());
        }
    };
    // Finding out how it would be read took a moment too.
    confirmed(place)?;
    allowed()?;
    Ok(http::Client::new(access, token)?)
}

/// Refuses when another repository is at `place` by now.
fn confirmed(place: &CheckoutPlace) -> Result<(), TrackerError> {
    Ok(place.confirm().map_err(crate::launch::LaunchError::from)?)
}

/// The tracker's board, when the forge's pull requests can be on it: on the same server. Another's board of the same owner
/// and number has nothing to do with it.
fn shared_board(
    tracker: Option<&TrackerProvider>,
    forge: &GitHubForge,
) -> Option<crate::config::tables::tracker::GitHubProject> {
    match tracker {
        Some(TrackerProvider::GitHub(github)) if github.host == forge.host => Some(github.project.clone()),
        Some(TrackerProvider::GitHub(_) | TrackerProvider::Linear(_)) | None => None,
    }
}

/// A GitHub tracker's service: github.com, whose remotes aren't even read, or one that takes the user's agreement.
enum TrackerService {
    Agreed(Agreed),
    Asked(Service),
}

/// Where the clone's remotes lead, looked up when a role first needs it, and once for both.
struct CloneRemotes<'a> {
    place: &'a CheckoutPlace,
    read: std::sync::OnceLock<Result<Remotes, RemotesError>>,
}

impl<'a> CloneRemotes<'a> {
    fn of(place: &'a CheckoutPlace) -> Self {
        Self {
            place,
            read: std::sync::OnceLock::new(),
        }
    }

    fn read(&self) -> Result<Remotes, RemotesError> {
        self.read.get_or_init(|| agreements::remotes::read(self.place)).clone()
    }
}

/// What the project's files set up a GitHub tracker to use.
fn tracker_service(
    remotes: &CloneRemotes<'_>,
    config: &GitHubTracker,
    servers: &ResolvedMcp,
) -> Result<TrackerService, TrackerError> {
    let variable = credential::github_variable(servers, config.mcp_server.as_str())?;
    if config.host.is_github_com() {
        let agreed = Agreed::tracker_on_github_com(&config.repository, &variable);
        return Ok(TrackerService::Agreed(agreed));
    }
    let service = Service::tracker(&config.host, &config.repository, &variable, remotes.read()?);
    Ok(TrackerService::Asked(service))
}

/// What the project's files set up the forge to use, with where the clone's remotes lead now.
fn forge_service(
    remotes: &CloneRemotes<'_>,
    config: &GitHubForge,
    servers: &ResolvedMcp,
) -> Result<Service, TrackerError> {
    let variable = credential::github_variable(servers, config.mcp_server.as_str())?;
    Ok(Service::forge(
        &config.host,
        &config.repository,
        &variable,
        remotes.read()?,
    ))
}

/// What `place`'s files propose that takes the user's agreement.
pub struct Proposals {
    /// The services of its roles that take a yes, whatever the user said, or why one can't be told. The tracker's is asked
    /// about without the workflows too: a connection needs it.
    pub services: Vec<Result<Service, String>>,
    /// How work lands.
    pub shipping: Result<Shipping, ConfigError>,
    /// The other way for it to land, when there is one.
    pub landing: Result<Option<Subject>, RemotesError>,
}

/// The settings of `place`'s project, and the MCP servers of them that count.
fn settings(context: &Context<'_>, place: &CheckoutPlace) -> Result<(Resolved, bool), TrackerError> {
    let workspace = place.workspace();
    let trust = (context.trust)(place)?;
    let resolved = crate::config::resolve(
        &workspace,
        &context.config.paths,
        crate::config::SessionRuntime::Host,
        &trust.filter(),
    )?;
    Ok((resolved, trust.pi_trusts()))
}

/// What `place`'s files propose now.
pub fn proposals(context: &Context<'_>, place: &CheckoutPlace) -> Result<Proposals, TrackerError> {
    let (resolved, trusted) = settings(context, place)?;
    let servers = match trusted {
        true => resolved.mcp,
        false => resolved.mcp_global,
    };
    let remotes = CloneRemotes::of(place);
    let tracker = || {
        let Role::On {
            config: TrackerProvider::GitHub(github),
            ..
        } = resolved.tracker.as_ref().map_err(ConfigError::to_string)?
        else {
            return Ok(None);
        };
        let servers = servers.as_ref().map_err(ConfigError::to_string)?;
        match tracker_service(&remotes, github, servers).map_err(|e| e.to_string())? {
            TrackerService::Agreed(_) => Ok(None),
            TrackerService::Asked(service) => Ok(Some(service)),
        }
    };
    let forge = || {
        let config = match resolved.forge.as_ref().map_err(ConfigError::to_string)? {
            Role::On {
                config: ForgeProvider::GitHub(github),
                ..
            } => github,
            Role::Off(_) => return Ok(None),
        };
        let servers = servers.as_ref().map_err(ConfigError::to_string)?;
        let service = forge_service(&remotes, config, servers).map_err(|e| e.to_string())?;
        Ok(service.needs_answer().then_some(service))
    };
    let services: [Result<Option<Service>, String>; 2] = [tracker(), forge()];
    let landing = match &resolved.shipping {
        Ok(shipping) => agreements::proposed_landing(shipping, || remotes.read()),
        Err(_) => Ok(None),
    };
    Ok(Proposals {
        services: services.into_iter().filter_map(Result::transpose).collect(),
        shipping: resolved.shipping,
        landing,
    })
}

/// What a project's files say about connecting it: the tracker, and what the user's own files answer.
pub struct Connectable {
    pub proposal: Result<connection::Proposal, connection::CantConnect>,
    pub sync: Result<SyncSettings, ConfigError>,
}

/// What the files of the project at `source` say about connecting it now, with or without the workflows.
pub fn connectable(context: &Context<'_>, source: &CheckoutPlace) -> Result<Connectable, TrackerError> {
    let (resolved, trusted) = settings(context, source)?;
    let servers = match trusted {
        true => resolved.mcp,
        false => resolved.mcp_global,
    };
    let unreadable = |e: ConfigError| connection::CantConnect::Settings(e.to_string());
    let proposal = resolved.tracker.map_err(unreadable).and_then(|tracker| {
        connection::Proposal::of(&tracker, &servers.map_err(unreadable)?, || {
            agreements::remotes::read(source)
        })
    });
    Ok(Connectable {
        proposal,
        sync: resolved.sync,
    })
}

/// What there is to read at `place`, from a round of checks that waited for no token.
async fn target(
    context: &Context<'_>,
    place: &CheckoutPlace,
    request: &mut Request,
    timings: &mut Timings,
) -> Result<Target, TrackerError> {
    for _ in 0..ROUNDS {
        let before = request.waited;
        let found = look(context, place, request, timings).await?;
        if request.waited == before {
            return Ok(found);
        }
        request.failed = found.failed();
    }
    Err(TrackerError::KeepsChanging)
}

/// One round: everything that decides what may be read at `place`, and with which tokens.
async fn look(
    context: &Context<'_>,
    place: &CheckoutPlace,
    request: &mut Request,
    timings: &mut Timings,
) -> Result<Target, TrackerError> {
    let since = context.tokens.since();
    let Failed {
        tracker: tracker_failed,
        forge: forge_failed,
    } = std::mem::take(&mut request.failed);
    let (trust, resolved) = timed(&mut timings.config, async {
        let trust = (context.trust)(place)?;
        let workspace = place.workspace();
        let resolved = crate::config::resolve(
            &workspace,
            &context.config.paths,
            crate::config::SessionRuntime::Host,
            &trust.filter(),
        )?;
        Ok::<_, TrackerError>((trust, resolved))
    })
    .await?;
    let configured = Configured::of(&resolved);
    let workflows = resolved.workflows?;
    let forge = match resolved.forge? {
        Role::On {
            config: ForgeProvider::GitHub(github),
            ..
        } => Some(github),
        Role::Off(_) => None,
    };
    // The tracker's table is the workflows' own; the forge's isn't.
    let tracker = match (&workflows, &forge) {
        (Workflows::Off { path }, None) => return Ok(Target::WorkflowsOff(path.clone())),
        (Workflows::Off { .. }, Some(_)) => None,
        (Workflows::On { .. }, forge) => match (resolved.tracker?, forge) {
            (Role::Off(off), None) => return Ok(Target::NoTracker(off)),
            (Role::Off(_), Some(_)) => None,
            (Role::On { config, .. }, _) => Some(config),
        },
    };
    let board = forge.as_ref().and_then(|forge| shared_board(tracker.as_ref(), forge));
    let servers = match trust.pi_trusts() {
        true => resolved.mcp?,
        false => resolved.mcp_global?,
    };
    let (remotes, lookups) = (
        CloneRemotes::of(place),
        credential::Lookups::of(trust, request.cache, since),
    );
    let agree = |service: Service| service.agree(|subject| (context.standing)(place, subject));
    let workers = timed(&mut timings.workers, async {
        Ok::<_, TrackerError>(crate::project::worker_items(&(context.workers)(place)))
    })
    .await?;
    let mut active: Vec<TrackerItemId> = workers.iter().filter_map(|w| w.item_id.parse().ok()).collect();
    active.sort();
    active.dedup();
    let tracker = match (tracker, tracker_failed) {
        (None, _) => None,
        (Some(_), Some(failed)) => Some(Err(failed)),
        (Some(tracker), None) => Some(
            async {
                let mut asked = None;
                let (access, prompt) = match &tracker {
                    TrackerProvider::GitHub(github) => {
                        let agreed = match tracker_service(&remotes, github, &servers)? {
                            TrackerService::Agreed(agreed) => agreed,
                            TrackerService::Asked(service) => agree(asked.insert(service).clone())?,
                        };
                        let prompt = FirstPrompt::of(&workflows, agreed.host().is_github_com());
                        (Access::GitHub(agreed), prompt)
                    }
                    TrackerProvider::Linear(linear) => {
                        let variable = credential::variable(&servers, linear.mcp_server.as_str())?;
                        (Access::Linear { variable }, FirstPrompt::of(&workflows, true))
                    }
                };
                let allowed = || asked.clone().map_or(Ok(()), |service| agree(service).map(drop));
                let what = (ListedRole::Tracker, &access);
                let client = connect(context, place, &lookups, what, request, timings, allowed).await?;
                Ok(Connection {
                    prompt,
                    tracker,
                    client,
                    active,
                })
            }
            .await,
        ),
    };
    let forge = match (forge, forge_failed) {
        (None, _) => None,
        (Some(_), Some(failed)) => Some(Err(failed)),
        (Some(forge), None) => Some(
            async {
                let service = forge_service(&remotes, &forge, &servers)?;
                let agreed: Agreed = agree(service.clone())?;
                let prompt = FirstPrompt::of(&workflows, agreed.host().is_github_com());
                let repository = agreed.repository().clone();
                let access = Access::GitHub(agreed);
                let allowed = || agree(service.clone()).map(drop);
                let what = (ListedRole::Forge, &access);
                let client = connect(context, place, &lookups, what, request, timings, allowed).await?;
                Ok(ForgeConnection {
                    prompt,
                    repository,
                    forge,
                    board,
                    client,
                })
            }
            .await,
        ),
    };
    Ok(Target::Roles(Box::new(Roles {
        tracker,
        forge,
        configured,
        workers,
    })))
}

/// The tracker's part and the forge's part of a reply, each read on its own: a role that fails is a problem next to
/// the other's items; both failing is the tracker's error.
async fn read_roles(
    tracker: Option<Result<Connection, TrackerError>>,
    forge: Option<Result<ForgeConnection, TrackerError>>,
    timings: &mut Timings,
    read_tracker: impl AsyncFnOnce(&Connection) -> Result<Vec<Item>, TrackerError>,
    read_forge: impl AsyncFnOnce(&ForgeConnection) -> Result<Vec<Item>, TrackerError>,
) -> Result<Listing, TrackerError> {
    let provider = match &tracker {
        Some(Ok(Connection {
            tracker: TrackerProvider::GitHub(_),
            ..
        })) => Some(Provider::Github),
        Some(Ok(Connection {
            tracker: TrackerProvider::Linear(_),
            ..
        })) => Some(Provider::Linear),
        Some(Err(_)) | None => None,
    };
    let tracked = match tracker {
        None => None,
        Some(Ok(connection)) => {
            let read = timed(&mut timings.tracker, read_tracker(&connection)).await;
            Some(read.map(|items| connection.prompt.on(items)))
        }
        Some(Err(e)) => Some(Err(e)),
    };
    let pulled = match forge {
        None => None,
        Some(Ok(connection)) => {
            let read = timed(&mut timings.tracker, read_forge(&connection)).await;
            Some(read.map(|items| connection.prompt.on(items)))
        }
        Some(Err(e)) => Some(Err(e)),
    };
    let mut items = Vec::new();
    let mut problems = Vec::new();
    let mut failed = None;
    let mut read = false;
    for (role, part) in [(ListedRole::Tracker, tracked), (ListedRole::Forge, pulled)] {
        match part {
            None => {}
            Some(Ok(part)) => {
                read = true;
                items.extend(part);
            }
            Some(Err(e)) => {
                problems.push(RoleProblem {
                    role,
                    message: e.to_string(),
                });
                failed.get_or_insert(e);
            }
        }
    }
    match (read, failed) {
        // Every role that's on failed: the first one's error.
        (false, Some(e)) => Err(e),
        (true, Some(_) | None) | (false, None) => Ok(Listing::Ready {
            provider,
            items,
            problems,
        }),
    }
}

/// One list of `workspace`'s tracker's open items, and on Recent its forge's incoming pull requests, with the time each
/// step took (also when it failed).
pub async fn list(
    context: &Context<'_>,
    workspace: &crate::project::place::CheckoutPlace,
    list: List,
) -> (Result<Listing, TrackerError>, Timings) {
    let mut timings = Timings::default();
    let result = async {
        let mut tries = Tries::new(context, workspace);
        loop {
            let listing = match tries.target(&mut timings).await? {
                Target::WorkflowsOff(path) => Ok(Listing::WorkflowsOff { path }),
                Target::NoTracker(off) => Ok(Listing::NoTracker(off)),
                Target::Roles(roles) => list_in(*roles, list, &mut timings).await,
            };
            if tries.answered().await {
                return listing;
            }
        }
    }
    .await;
    (result, timings)
}

/// [`list`], in the roles' connections.
async fn list_in(roles: Roles, list: List, timings: &mut Timings) -> Result<Listing, TrackerError> {
    // Pull requests are newest first: they join the Recent list.
    let forge = match list {
        List::Recent => roles.forge,
        List::Priority => None,
    };
    read_roles(
        roles.tracker,
        forge,
        timings,
        async |c: &Connection| match &c.tracker {
            TrackerProvider::GitHub(config) => github::list(&c.client, config, list, &c.active).await,
            TrackerProvider::Linear(config) => linear::list(&c.client, config, list, &c.active).await,
        },
        async |c: &ForgeConnection| forge::recent(&c.client, &c.forge, c.board.as_ref()).await,
    )
    .await
}

/// The open items of `workspace`'s tracker and the incoming pull requests of its forge that `query` finds, with the time
/// each step took: the item a reference (`#12`, `ENG-12`) or a pasted link names, or a text search. Naming one item
/// finds it even when a worker is for it (`Item::worker` says which); a text search leaves such items out. A link to
/// another repository or team than the project's tracker and forge is refused, saying so.
pub async fn search(
    context: &Context<'_>,
    workspace: &crate::project::place::CheckoutPlace,
    query: &str,
) -> (Result<Listing, TrackerError>, Timings) {
    let mut timings = Timings::default();
    let result = async {
        let mut tries = Tries::new(context, workspace);
        loop {
            let listing = match tries.target(&mut timings).await? {
                Target::WorkflowsOff(path) => Ok(Listing::WorkflowsOff { path }),
                Target::NoTracker(off) => Ok(Listing::NoTracker(off)),
                Target::Roles(roles) => search_in(*roles, query, &mut timings).await,
            };
            if tries.answered().await {
                return listing;
            }
        }
    }
    .await;
    (result, timings)
}

/// [`search`], in the roles' connections.
async fn search_in(roles: Roles, query: &str, timings: &mut Timings) -> Result<Listing, TrackerError> {
    let Roles {
        tracker,
        forge,
        configured,
        workers,
    } = roles;
    let listing = match query::parse(query, &configured.hosts()) {
        query::Query::Text(text) => {
            let asked = configured.for_words(text)?;
            read_roles(
                tracker.filter(|_| asked.tracker),
                forge.filter(|_| asked.forge),
                timings,
                async |c: &Connection| match &c.tracker {
                    // A reference names one item: found with or without a worker.
                    TrackerProvider::GitHub(config) => {
                        let active = if github::reference(text).is_some() {
                            &[][..]
                        } else {
                            &c.active
                        };
                        github::search(&c.client, config, text, active).await
                    }
                    TrackerProvider::Linear(config) => {
                        let active = if linear::reference(text).is_some() {
                            &[][..]
                        } else {
                            &c.active
                        };
                        linear::search(&c.client, config, text, active).await
                    }
                },
                async |c: &ForgeConnection| forge::search(&c.client, &c.forge, c.board.as_ref(), text).await,
            )
            .await?
        }
        query::Query::Link(link) => by_link(tracker, forge, &configured, link, timings).await?,
    };
    Ok(with_workers(listing, &workers))
}

/// The item `item` is on its tracker or forge. Only the role on its own server and in its own repository is asked: another
/// would learn its number, and may have one of its own.
pub async fn look_up(
    context: &Context<'_>,
    workspace: &CheckoutPlace,
    item: &crate::relations::TrackerItem,
) -> (Result<Listing, TrackerError>, Timings) {
    let mut timings = Timings::default();
    let result = async {
        let mut tries = Tries::new(context, workspace);
        loop {
            let listing = match tries.target(&mut timings).await? {
                Target::WorkflowsOff(path) => Ok(Listing::WorkflowsOff { path }),
                Target::NoTracker(off) => Ok(Listing::NoTracker(off)),
                Target::Roles(roles) => look_up_in(*roles, item, &mut timings).await,
            };
            if tries.answered().await {
                return listing;
            }
        }
    }
    .await;
    (result, timings)
}

/// [`look_up`], in the roles' connections.
async fn look_up_in(
    roles: Roles,
    item: &crate::relations::TrackerItem,
    timings: &mut Timings,
) -> Result<Listing, TrackerError> {
    let link = query::link_to(item)
        .ok_or_else(|| TrackerError::NotFound(format!("{} has no reference or link to find it by", item.id)))?;
    by_link(roles.tracker, roles.forge, &roles.configured, link, timings).await
}

/// The item `link` names, asked of the roles it can be in; a role that failed says why.
async fn by_link(
    tracker: Option<Result<Connection, TrackerError>>,
    forge: Option<Result<ForgeConnection, TrackerError>>,
    configured: &Configured,
    link: query::Link,
    timings: &mut Timings,
) -> Result<Listing, TrackerError> {
    // A board item's link names the item only: the board says which issue or pull request it is.
    let link = match link {
        query::Link::GitHubBoardItem(item) => {
            let link = query::Link::GitHubBoardItem(item.clone());
            let asked = configured.for_link(&link);
            // The same board on the same server, whichever role's connection there is. The forge has one only while the
            // tracker is on: without workflows its board is nobody's.
            let board = match (&tracker, &forge) {
                (Some(Ok(connection)), _) if asked.tracker => Some(&connection.client),
                (_, Some(Ok(connection))) if asked.forge && connection.board.is_some() => Some(&connection.client),
                (_, _) => None,
            };
            let found = match (board, tracker.as_ref().filter(|_| asked.tracker)) {
                (Some(client), _) => timed(&mut timings.tracker, github::board_item(client, &item)).await?,
                (None, Some(Err(_))) => {
                    // It's on this tracker's board, which can't be read: the reason is the answer.
                    return read_roles(tracker, None, timings, async |_| Ok(vec![]), async |_| Ok(vec![])).await;
                }
                (None, Some(Ok(_)) | None) => None,
            };
            found.ok_or_else(|| {
                TrackerError::NotFound(format!(
                    "{} isn't an issue or pull request on this project's board",
                    link.describe()
                ))
            })?
        }
        query::Link::GitHub { .. } | query::Link::LinearIssue(_) | query::Link::LinearProject(_) => link,
    };
    let asked = configured.for_link(&link);
    let (tracker, forge) = (tracker.filter(|_| asked.tracker), forge.filter(|_| asked.forge));
    if tracker.is_none() && forge.is_none() {
        return Err(TrackerError::NotFound(format!(
            "{} isn't in this project's tracker or forge",
            link.describe()
        )));
    }
    read_roles(
        tracker,
        forge,
        timings,
        async |c: &Connection| look_up_tracker(c, &link).await,
        async |c: &ForgeConnection| look_up_forge(c, &link).await,
    )
    .await
}

fn tracker_takes(tracker: &TrackerProvider, link: &query::Link) -> bool {
    match (tracker, link) {
        (
            TrackerProvider::GitHub(config),
            query::Link::GitHub {
                host,
                repository,
                kind: query::GitHubKind::Issue | query::GitHubKind::Either,
                ..
            },
        ) => *host == config.host && repository.eq_ignore_ascii_case(&github::repository(config)),
        (TrackerProvider::Linear(_), query::Link::LinearIssue(_) | query::Link::LinearProject(_)) => true,
        (
            TrackerProvider::GitHub(_),
            query::Link::GitHub {
                kind: query::GitHubKind::PullRequest,
                ..
            }
            | query::Link::LinearIssue(_)
            | query::Link::LinearProject(_),
        )
        | (TrackerProvider::Linear(_), query::Link::GitHub { .. })
        // Resolved to its issue or pull request before this asks.
        | (_, query::Link::GitHubBoardItem(_)) => false,
    }
}

fn forge_takes(forge: &GitHubForge, link: &query::Link) -> bool {
    match link {
        query::Link::GitHub {
            host,
            repository,
            kind: query::GitHubKind::PullRequest | query::GitHubKind::Either,
            ..
        } => *host == forge.host && repository.eq_ignore_ascii_case(&forge::repository(forge)),
        query::Link::GitHub {
            kind: query::GitHubKind::Issue,
            ..
        }
        | query::Link::GitHubBoardItem(_)
        | query::Link::LinearIssue(_)
        | query::Link::LinearProject(_) => false,
    }
}

/// The tracker's item a link names, with or without a worker; none when this tracker doesn't take it.
async fn look_up_tracker(c: &Connection, link: &query::Link) -> Result<Vec<Item>, TrackerError> {
    if !tracker_takes(&c.tracker, link) {
        return Ok(Vec::new());
    }
    match (&c.tracker, link) {
        (TrackerProvider::GitHub(config), query::Link::GitHub { number, .. }) => {
            github::search(&c.client, config, &format!("#{number}"), &[]).await
        }
        (TrackerProvider::Linear(config), query::Link::LinearIssue(identifier)) => {
            linear::issue(&c.client, config, identifier).await
        }
        (TrackerProvider::Linear(config), query::Link::LinearProject(slug)) => {
            linear::project(&c.client, config, slug).await
        }
        (TrackerProvider::GitHub(_), query::Link::LinearIssue(_) | query::Link::LinearProject(_))
        | (TrackerProvider::Linear(_), query::Link::GitHub { .. })
        | (_, query::Link::GitHubBoardItem(_)) => Ok(Vec::new()),
    }
}

/// The forge's pull request a link names; none when this forge doesn't take it.
async fn look_up_forge(c: &ForgeConnection, link: &query::Link) -> Result<Vec<Item>, TrackerError> {
    match link {
        query::Link::GitHub { number, .. } if forge_takes(&c.forge, link) => {
            forge::search(&c.client, &c.forge, c.board.as_ref(), &format!("#{number}")).await
        }
        query::Link::GitHub { .. }
        | query::Link::GitHubBoardItem(_)
        | query::Link::LinearIssue(_)
        | query::Link::LinearProject(_) => Ok(Vec::new()),
    }
}

/// The listing with each item's worker named, when the project has one for it (compared as typed IDs, so GitHub's
/// owner and repository match whatever their case).
fn with_workers(listing: Listing, workers: &[crate::project::WorkerItem]) -> Listing {
    match listing {
        Listing::Ready {
            provider,
            items,
            problems,
        } => Listing::Ready {
            provider,
            items: items
                .into_iter()
                .map(|item| Item {
                    worker: workers
                        .iter()
                        .find(|w| w.item_id.parse::<TrackerItemId>().is_ok_and(|id| id == item.id))
                        .map(|w| w.worker.clone()),
                    ..item
                })
                .collect(),
            problems,
        },
        Listing::WorkflowsOff { .. } | Listing::NoTracker(_) => listing,
    }
}

#[cfg(test)]
mod tests;
