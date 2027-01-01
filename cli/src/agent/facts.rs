//! Facts: the session's view, which only the daemon knows, asked over the channel instead of inherited from
//! environment snapshots.
//!
//! A [`Facts`] value is built once at launch and kept on the session's handle. Any caller of the session but the
//! launch helper may ask (`facts`): pi, a process pi started, or a bash call. Commands that need the session's view
//! ([`View`]) ask through [`Context`]; outside a session they read the configuration and the state database
//! themselves.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{KeptGrants, Paths, SessionRuntime};

/// A session's view, as the daemon decided it at launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// Where the session's pi runs.
    pub runtime: SessionRuntime,
    #[serde(default)]
    pub reviewers: crate::pi::models::Reviewers,
    /// Which workflow gates wait for the user: the session's, or its chat's. Read live, so the user's change applies to
    /// the next gate decision; no request on the channel changes them.
    #[serde(default)]
    pub gates: crate::session::gates::Gates,
    /// Which grants the session keeps, and whose its settings files are: the launch's, so a later trust decision or commit
    /// doesn't widen a running session. Each answer looks at the project's local files again and only takes from it.
    pub grants: KeptGrants,
    /// The session's protected files: the definition the daemon checks a protected write against.
    pub protected: super::Protected,
    /// The global tier.
    pub global: PathBuf,
    /// The session's workspace and what its checkout is.
    pub workspace: FactWorkspace,
    /// Where the project's `config.local.toml` came from, or will have once it's written: only when asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_config: Option<crate::config::LocalOrigin>,
    /// Whose session it is: the user's own session, a thread, or a chat's internal one (the chat extension runs in a
    /// chat's and a thread's).
    pub owner: FactOwner,
}

/// Whose session it is, as `facts` names it: a chat's carries the chat and its subject; a thread carries its project's
/// chat, whose memory it shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactOwner {
    /// The user's session in a worker.
    Standalone,
    /// The user's session at the project's source: a focused project chat.
    Thread {
        /// The project's chat.
        chat: crate::chat::ChatId,
        source: PathBuf,
    },
    Chat {
        chat: crate::chat::ChatId,
        subject: FactSubject,
    },
}

/// A chat's subject as `facts` names it: with a parent's kind, which the chat itself leaves to the relations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactSubject {
    App,
    Project {
        source: PathBuf,
    },
    Parent {
        source: PathBuf,
        item: crate::relations::TrackerItem,
        /// An Epic or a parent Task: the relations' kind, else the one its chat was started with; none when neither says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<crate::relations::ParentKind>,
    },
}

impl FactSubject {
    /// `subject`, with a parent's kind when it's a parent's. None for a scope's: no session runs its chat yet.
    pub fn of(subject: crate::chat::ChatSubject, parent: Option<crate::relations::ParentKind>) -> Option<Self> {
        use crate::chat::ChatSubject;
        match subject {
            ChatSubject::App => Some(FactSubject::App),
            ChatSubject::Project { project } => Some(FactSubject::Project { source: project.path }),
            ChatSubject::Parent { project, item } => Some(FactSubject::Parent {
                source: project.path,
                item,
                parent,
            }),
            ChatSubject::Scope { .. } => None,
        }
    }
}

/// A session's workspace: the folder pi runs in, its checkout, and the checkout's relation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactWorkspace {
    pub path: PathBuf,
    pub checkout: PathBuf,
    pub relation: FactRelation,
}

/// A checkout's relation, as `facts` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactRelation {
    Source,
    Worker { source: PathBuf, name: String },
}

impl FactWorkspace {
    /// The checkout whose settings the session follows.
    pub fn source(&self) -> &Path {
        match &self.relation {
            FactRelation::Source => &self.checkout,
            FactRelation::Worker { source, .. } => source,
        }
    }

    pub fn of(workspace: &crate::project::Workspace) -> Self {
        Self {
            path: workspace.path.clone(),
            checkout: workspace.checkout.clone(),
            relation: match &workspace.relation {
                crate::project::Relation::Source => FactRelation::Source,
                crate::project::Relation::Worker { source, name } => FactRelation::Worker {
                    source: source.clone(),
                    name: name.clone(),
                },
            },
        }
    }
}

/// What `facts` answers: the session's facts, or that it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FactsAnswer {
    Facts(Box<Facts>),
    Ended,
}

/// The `facts` request, as the Rust client sends it.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename = "facts")]
pub struct FactsRequest {
    /// Also where the project's `config.local.toml` came from, which may search Git's history.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub local_config: bool,
}

/// Where the project's `config.local.toml` came from, as the session's daemon says; `None` when it can't be asked.
pub fn local_origin(context: &Context) -> Option<crate::config::LocalOrigin> {
    match context {
        Context::NoSession => None,
        Context::Session { socket, token } => {
            match super::client::request::<FactsAnswer>(socket, token, &FactsRequest { local_config: true }).ok()? {
                FactsAnswer::Facts(facts) => facts.local_config,
                FactsAnswer::Ended => None,
            }
        }
    }
}

/// Where this process runs: in a session the daemon launched (its socket and this process's token), or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Context {
    Session { socket: PathBuf, token: String },
    NoSession,
}

impl Context {
    /// From this process's environment: both channel variables set and nonempty, or no session.
    pub fn current() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        match (var(super::SOCKET_ENV), var(super::TOKEN_ENV)) {
            (Some(socket), Some(token)) => Context::Session {
                socket: PathBuf::from(socket),
                token: token.to_string_lossy().into_owned(),
            },
            (Some(_) | None, Some(_) | None) => Context::NoSession,
        }
    }
}

/// Why a session's facts couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum FactsError {
    #[error("can't read this session's facts: {0}")]
    Client(#[from] super::client::ClientError),
    #[error("can't read this session's facts: the session ended")]
    Ended,
}

/// The view a command reads configuration with: the session's facts inside a session, this process's own outside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    Session(Box<Facts>),
    NoSession,
}

impl View {
    /// Asks the daemon in a session; outside one, nothing to ask.
    pub fn current() -> Result<Self, FactsError> {
        Self::of(&Context::current())
    }

    pub fn of(context: &Context) -> Result<Self, FactsError> {
        match context {
            Context::NoSession => Ok(View::NoSession),
            Context::Session { socket, token } => {
                match super::client::request::<FactsAnswer>(socket, token, &FactsRequest { local_config: false })? {
                    FactsAnswer::Facts(facts) => Ok(View::Session(facts)),
                    FactsAnswer::Ended => Err(FactsError::Ended),
                }
            }
        }
    }

    /// The paths configuration is read with: `--config-home` when given, else the session's global tier, else this
    /// process's.
    pub fn paths(&self, config_home: Option<&Path>) -> Paths {
        let mut paths = Paths::current();
        match (config_home, self) {
            (Some(dir), View::Session(_) | View::NoSession) => paths.global = dir.to_path_buf(),
            (None, View::Session(facts)) => paths.global = facts.global.clone(),
            (None, View::NoSession) => {}
        }
        paths
    }

    /// The runtime permissions resolve for when the caller doesn't name one: the session's, else the host.
    pub fn runtime(&self) -> SessionRuntime {
        match self {
            View::Session(facts) => facts.runtime,
            View::NoSession => SessionRuntime::Host,
        }
    }

    /// What the session keeps, or `None` outside a session (the caller reads the state database).
    pub fn grants(&self) -> Option<&KeptGrants> {
        match self {
            View::Session(facts) => Some(&facts.grants),
            View::NoSession => None,
        }
    }

    /// The session's protected files, or `None` outside a session (the caller computes the workspace's).
    pub fn protected(&self) -> Option<&super::Protected> {
        match self {
            View::Session(facts) => Some(&facts.protected),
            View::NoSession => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(global: &Path) -> Facts {
        Facts {
            runtime: SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            grants: crate::config::GrantFilter::All.into(),
            protected: super::super::Protected::new(&super::super::ProtectedFacts {
                source: Path::new("/r"),
                checkout: Path::new("/r"),
                levels: &[],
                agent_dirs: &[],
                fnox_files: &[],
                global,
                home: Path::new("/h"),
                excluded: &[],
            }),
            global: global.to_path_buf(),
            local_config: None,
            workspace: FactWorkspace {
                path: "/r.workers/w".into(),
                checkout: "/r.workers/w".into(),
                relation: FactRelation::Worker {
                    source: "/r".into(),
                    name: "w".into(),
                },
            },
            owner: FactOwner::Chat {
                chat: 4,
                subject: FactSubject::Project { source: "/r".into() },
            },
        }
    }

    /// The answer's wire shape: what the pi package's client reads.
    #[test]
    fn the_answer_is_one_typed_line() {
        let json = serde_json::to_value(FactsAnswer::Facts(Box::new(facts(Path::new("/g"))))).unwrap();
        assert_eq!(json["type"], "facts");
        assert_eq!(json["runtime"], "sandbox");
        assert_eq!(json["grants"]["repository"], serde_json::json!({"kind": "all"}));
        assert_eq!(json["global"], "/g");
        assert_eq!(
            json["gates"],
            serde_json::json!({"plan": false, "submit": true, "ship": true})
        );
        assert_eq!(json["workspace"]["relation"]["kind"], "worker");
        assert_eq!(json["workspace"]["relation"]["source"], "/r");
        assert_eq!(json["protected"]["source"], "/r");
        assert_eq!(
            json["owner"],
            serde_json::json!({"kind": "chat", "chat": 4, "subject": {"kind": "project", "source": "/r"}})
        );
        let back: FactsAnswer = serde_json::from_value(json).unwrap();
        assert_eq!(back, FactsAnswer::Facts(Box::new(facts(Path::new("/g")))));
    }

    /// A thread names its project's chat; a parent's chat names its kind next to its item.
    #[test]
    fn thread_and_parent_owners_on_the_wire() {
        let thread = FactOwner::Thread {
            chat: 4,
            source: "/r".into(),
        };
        assert_eq!(
            serde_json::to_value(&thread).unwrap(),
            serde_json::json!({"kind": "thread", "chat": 4, "source": "/r"})
        );
        let item = crate::relations::TrackerItem {
            id: "github:o/r#427".parse().unwrap(),
            reference: Some("#427".into()),
            title: "Endless chats".into(),
            url: None,
        };
        let subject = FactSubject::of(
            crate::chat::ChatSubject::Parent {
                project: crate::chat::tests::project(1, "/r"),
                item,
            },
            Some(crate::relations::ParentKind::Epic),
        )
        .unwrap();
        let json = serde_json::to_value(&subject).unwrap();
        assert_eq!(json["kind"], "parent");
        assert_eq!(json["parent"], "epic");
        assert_eq!(json["item"]["reference"], "#427");
        assert_eq!(serde_json::from_value::<FactSubject>(json).unwrap(), subject);
    }

    /// A session's view decides the global tier and runtime unless the caller names its own; outside one, this
    /// process's.
    #[test]
    fn the_view_decides_what_the_caller_leaves_open() {
        let session = View::Session(Box::new(facts(Path::new("/session-global"))));
        assert_eq!(session.paths(None).global, Path::new("/session-global"));
        assert_eq!(session.paths(Some(Path::new("/flag"))).global, Path::new("/flag"));
        assert_eq!(session.runtime(), SessionRuntime::Sandbox);
        assert_eq!(session.grants(), Some(&crate::config::GrantFilter::All.into()));
        assert!(session.protected().is_some());
        assert_eq!(View::NoSession.paths(None).global, Paths::current().global);
        assert_eq!(View::NoSession.runtime(), SessionRuntime::Host);
        assert_eq!(View::NoSession.grants(), None);
        assert!(View::NoSession.protected().is_none());
    }

    /// A session keeps its grants whatever the state database is; outside one, a database this binary can't read keeps
    /// none, and reading the decision says why.
    #[test]
    fn a_session_keeps_its_grants_when_trust_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("piton.db");
        rusqlite::Connection::open(&old)
            .unwrap()
            .execute_batch("CREATE TABLE host (id); PRAGMA user_version = 36;")
            .unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let paths = Paths {
            global: home.join(".config/piton"),
            home: home.clone(),
        };
        let repo = home.join("r");
        let piton = repo.join(crate::config::PITON_DIR);
        std::fs::create_dir_all(&piton).unwrap();
        std::fs::write(piton.join("config.toml"), "[sandbox]\npresets = [\"rust\"]\n").unwrap();
        let workspace = crate::project::Workspace {
            path: repo.clone(),
            checkout: repo,
            relation: crate::project::Relation::Source,
        };
        // Neither are the local files taken for the user's own then.
        let none = crate::config::KeptGrants::checked(
            crate::config::GrantFilter::None,
            ["config.local.toml", crate::config::LOCAL_MCP]
                .map(|name| {
                    let gone = crate::config::Owner::Repository(crate::config::GrantFilter::None);
                    (piton.join(name), gone)
                })
                .into(),
        );
        let session = View::Session(Box::new(facts(Path::new("/g"))));
        assert_eq!(
            crate::trust::current_filter(&session, &old, &workspace, &paths),
            crate::config::GrantFilter::All.into()
        );
        assert_eq!(
            crate::trust::current_filter(&View::NoSession, &old, &workspace, &paths),
            none
        );
        assert!(matches!(
            crate::trust::read_state(&old, &workspace, &paths),
            Err(crate::trust::ReadError::State(
                crate::state::StateError::BeforeConversion { .. }
            ))
        ));
    }
}
