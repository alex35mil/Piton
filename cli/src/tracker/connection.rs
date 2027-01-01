//! A project's connection to one tracker: which place it's to, what's exchanged with it, and whether it may be used now.
//! It decides what may be published, so it stands on the user's yes alone.
//!
//! - The project's files only propose where the tracker is ([`Proposal`]), and the user's own files answer what's
//!   exchanged ([`Exchange`]).
//! - Connecting is the user's yes to exactly these two ([`Yes`]). The newest is kept with the connection, and compared whole.
//! - [`look`] is the only way to a [`Connected`], which whoever reads from or writes to the tracker needs. When anything
//!   differs, or can't be told, the connection is paused: nothing may come in or go out until the user connects again.
//!
//! What's accepted is a short list, and everything else is refused with its reason ([`CantConnect`]). `state/trackers.rs`
//! keeps connections, `daemon/tracker_connections.rs` connects and looks, `agent/agreement_question.rs` asks in a session,
//! and `commands/tracker.rs` is the command.

use serde::{Deserialize, Serialize};

use super::{CredentialError, credential};
use crate::{
    agreements::{
        self,
        remotes::{Remotes, RemotesError},
    },
    config::{
        ResolvedMcp, Role, RoleOff,
        tables::{
            integration::GitHubHost,
            sync::OthersIssues,
            tracker::{OwnerType, TrackerProvider},
        },
    },
    project::identity::ProjectId,
    relations::{self, TrackerItemId},
};

/// A connection's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrackerId(pub u64);

/// One stretch of a connection, from connecting to disconnecting. What's read from the tracker belongs to the one it was read
/// in: after that ended, also when the same place is connected again, the reading doesn't count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub tracker: TrackerId,
    /// Which time this place is connected.
    pub nth: u32,
}

/// What's exchanged with a tracker: every question answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchange {
    pub comes_in: ComesIn,
    pub share_new_items: bool,
}

/// What comes in by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "kebab-case")]
pub enum ComesIn {
    Everything { others_issues: OthersIssues },
    AssignedToMe,
    Picked,
}

impl Exchange {
    /// The narrowest answers, which unset settings mean.
    #[cfg(test)]
    pub const NARROWEST: Exchange = Exchange {
        comes_in: ComesIn::Picked,
        share_new_items: false,
    };

    /// Each answer in a line, as the user is shown it.
    pub fn lines(&self) -> Vec<String> {
        let comes_in = match self.comes_in {
            ComesIn::Everything {
                others_issues: OthersIssues::Inbox,
            } => "everything; others' issues wait in the inbox",
            ComesIn::Everything {
                others_issues: OthersIssues::Backlog,
            } => "everything; others' issues go straight to Backlog",
            ComesIn::AssignedToMe => "what's assigned to you",
            ComesIn::Picked => "only what you pick",
        };
        let new_items = match self.share_new_items {
            true => "shared on the tracker",
            false => "private, until you share them",
        };
        vec![format!("Comes in: {comes_in}"), format!("New items: {new_items}")]
    }
}

/// Where a tracker's issues are. Two that are equal are one place, whoever connects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum TrackerPlace {
    #[serde(rename = "github")]
    GitHub {
        host: GitHubHost,
        repository: relations::Repository,
    },
    /// A team by its ID.
    Linear { team: String },
}

/// What names the place in the database: `github:github.com/acme/app`, `linear:<team id>`.
impl std::fmt::Display for TrackerPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrackerPlace::GitHub { host, repository } => write!(f, "github:{host}/{}", repository.name()),
            TrackerPlace::Linear { team } => write!(f, "linear:{team}"),
        }
    }
}

impl TrackerPlace {
    /// The provider's name in the database.
    pub fn provider(&self) -> &'static str {
        match self {
            TrackerPlace::GitHub { .. } => "github",
            TrackerPlace::Linear { .. } => "linear",
        }
    }

    /// Whether `issue` can be read where this place is: on the same server, in any repository or team.
    pub fn reaches(&self, issue: &TrackerItemId) -> bool {
        match (self, issue) {
            (TrackerPlace::GitHub { host, .. }, TrackerItemId::GitHub { host: theirs, .. }) => *host == **theirs,
            (TrackerPlace::Linear { .. }, TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. }) => {
                true
            }
            (TrackerPlace::GitHub { .. }, TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. })
            | (TrackerPlace::Linear { .. }, TrackerItemId::GitHub { .. }) => false,
        }
    }

    /// Whether `issue` can be an item's copy here. A Linear ID doesn't say its team, so only a read can tell.
    pub fn holds(&self, issue: &TrackerItemId) -> bool {
        match (self, issue) {
            (TrackerPlace::GitHub { repository, .. }, TrackerItemId::GitHub { owner, repo, .. }) => {
                self.reaches(issue) && repository.name() == format!("{owner}/{repo}")
            }
            (TrackerPlace::GitHub { .. }, TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. })
            | (TrackerPlace::Linear { .. }, _) => self.reaches(issue),
        }
    }
}

/// The GitHub Project whose fields hold the items' Status and Priority: items appear on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Board {
    owner: String,
    owner_type: OwnerType,
    number: u64,
}

/// A tracker as the settings name it: its place, and for GitHub the board its items are on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
enum Named {
    #[serde(rename = "github")]
    GitHub {
        host: GitHubHost,
        repository: relations::Repository,
        board: Board,
    },
    Linear {
        team: String,
    },
}

/// The tracker the project's files name now, with everything that decides where something would go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    tracker: Named,
    /// The environment variable whose value is the token.
    variable: String,
    /// Where the source's remotes lead: what tells this repository from another put in its place.
    remotes: Remotes,
}

/// What the files name can't be connected.
#[derive(Debug, thiserror::Error)]
pub enum CantConnect {
    #[error("the project's files name no tracker: add [tracker] to .piton/config.toml")]
    NoTracker,
    #[error("the tracker is turned off in {}", path.display())]
    Off { path: std::path::PathBuf },
    /// A settings file, or whose it is, can't be read.
    #[error("{0}")]
    Settings(String),
    #[error(
        "tracker.team is {team:?}, a name or a key, which can come to mean another team. Put the team's ID there: in \
         Linear, open the team, press ⌘K, and choose \"Copy model UUID\""
    )]
    TeamNotById { team: String },
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Remotes(#[from] RemotesError),
}

impl Proposal {
    /// What `tracker` proposes, with the MCP `servers` that count and the clone's `remotes`. A worker's own remotes don't
    /// matter: the connection is the project's.
    pub(super) fn of(
        tracker: &Role<TrackerProvider>,
        servers: &ResolvedMcp,
        remotes: impl FnOnce() -> Result<Remotes, RemotesError>,
    ) -> Result<Self, CantConnect> {
        let config = match tracker {
            Role::On { config, .. } => config,
            Role::Off(RoleOff::Absent) => return Err(CantConnect::NoTracker),
            Role::Off(RoleOff::Disabled { path }) => return Err(CantConnect::Off { path: path.clone() }),
        };
        let (tracker, variable) = match config {
            TrackerProvider::GitHub(github) => (
                Named::GitHub {
                    host: github.host.clone(),
                    repository: relations::Repository::on(&github.host, &github.repository),
                    board: Board {
                        owner: github.project.owner.as_str().to_string(),
                        owner_type: github.project.owner_type,
                        number: github.project.number.get(),
                    },
                },
                credential::github_variable(servers, github.mcp_server.as_str())?,
            ),
            TrackerProvider::Linear(linear) => (
                Named::Linear {
                    team: team_id(linear.team.as_str())?,
                },
                credential::variable(servers, linear.mcp_server.as_str())?,
            ),
        };
        Ok(Self {
            tracker,
            variable,
            remotes: remotes()?,
        })
    }

    pub fn place(&self) -> TrackerPlace {
        match &self.tracker {
            Named::GitHub { host, repository, .. } => TrackerPlace::GitHub {
                host: host.clone(),
                repository: repository.clone(),
            },
            Named::Linear { team } => TrackerPlace::Linear { team: team.clone() },
        }
    }

    /// Everything a yes to it covers.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = match &self.tracker {
            Named::GitHub {
                host,
                repository,
                board,
            } => {
                let owner_type = match board.owner_type {
                    OwnerType::User => "user",
                    OwnerType::Org => "organization",
                };
                // A board's owner is free text in the settings: nothing in it may pass for another line.
                let owner = board.owner.escape_debug();
                vec![
                    format!("Server: {host}"),
                    format!("Repository: {}", repository.name()),
                    format!("Board: number {} of the {owner_type} {owner}", board.number),
                ]
            }
            Named::Linear { team } => vec!["Server: linear.app".into(), format!("Team: {team}")],
        };
        lines.push(format!("Token: the value of {}", self.variable));
        lines.extend(self.remotes.describe());
        lines
    }

    /// The place as a question names it.
    pub fn name(&self) -> String {
        match &self.tracker {
            Named::GitHub { host, repository, .. } => match host.is_github_com() {
                true => format!("GitHub's {}", repository.name()),
                false => format!("{host}/{}", repository.name()),
            },
            Named::Linear { team } => format!("the Linear team {team}"),
        }
    }

    /// The same, from a clone whose remote is `address`.
    #[cfg(test)]
    pub fn cloned_from(self, address: &str) -> Self {
        Self {
            remotes: Remotes::for_tests(&[address], &[], None),
            ..self
        }
    }

    #[cfg(test)]
    pub fn for_tests(place: TrackerPlace) -> Self {
        let tracker = match place {
            TrackerPlace::GitHub { host, repository } => Named::GitHub {
                host,
                repository,
                board: Board {
                    owner: "acme".into(),
                    owner_type: OwnerType::Org,
                    number: 2,
                },
            },
            TrackerPlace::Linear { team } => Named::Linear { team },
        };
        Self {
            tracker,
            variable: "TOKEN".into(),
            remotes: Remotes::for_tests(&["git@github.com:acme/app.git"], &[], None),
        }
    }
}

#[cfg(test)]
impl TrackerPlace {
    /// A repository (`acme/app`, with a server in front when it isn't github.com).
    pub fn github(name: &str) -> Self {
        let repository = relations::Repository::try_from(name.to_string()).unwrap();
        let host = match name.split('/').collect::<Vec<_>>()[..] {
            [host, _, _] => GitHubHost::parse(host).unwrap(),
            _ => GitHubHost::default(),
        };
        TrackerPlace::GitHub { host, repository }
    }
}

/// A Linear team's ID in its one form: a UUID, in lower case.
fn team_id(team: &str) -> Result<String, CantConnect> {
    match super::linear::is_uuid(team) {
        true => Ok(team.to_lowercase()),
        false => Err(CantConnect::TeamNotById { team: team.to_string() }),
    }
}

/// What the user said yes to: where, and what's exchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yes {
    pub proposal: Proposal,
    pub exchange: Exchange,
}

impl Yes {
    /// What names everything the user is shown before they choose, their settings then included. An answer by it is refused
    /// once any of that changed.
    pub fn id(&self, project: ProjectId) -> String {
        let shown = serde_json::to_string(self).unwrap_or_default();
        agreements::short_hash(&format!("{project}\n{shown}"))
    }
}

/// A connection as it's kept: the newest yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptConnection {
    pub period: Period,
    pub yes: Yes,
    pub connected_at: u64,
}

/// A connection that may be used now: nothing of what the user said yes to has changed. Only [`look`] makes one. It holds
/// for that moment: whoever waits for something looks again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    period: Period,
    place: TrackerPlace,
    exchange: Exchange,
}

impl Connected {
    #[cfg_attr(not(test), expect(dead_code, reason = "#1151 keeps it with each read"))]
    pub fn period(&self) -> Period {
        self.period
    }

    pub fn place(&self) -> &TrackerPlace {
        &self.place
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "#1148 and #1151 follow it"))]
    pub fn exchange(&self) -> Exchange {
        self.exchange
    }
}

/// Where a project's connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    NotConnected,
    /// Nothing may come in or go out: `why`, a line for each reason.
    Paused {
        kept: KeptConnection,
        why: Vec<String>,
    },
    Connected(Connected),
}

/// Whether the connection `kept` may be used, given what the files say `now`: what they propose and answer, or why that
/// can't be told.
pub fn look(kept: Option<KeptConnection>, now: Result<Yes, String>) -> Standing {
    let Some(kept) = kept else {
        return Standing::NotConnected;
    };
    let why = match &now {
        Err(reason) => vec![reason.clone()],
        // The one comparison that counts is of the whole. What differs is only told.
        Ok(now) if *now == kept.yes => {
            return Standing::Connected(Connected {
                period: kept.period,
                place: kept.yes.proposal.place(),
                exchange: kept.yes.exchange,
            });
        }
        Ok(now) => differences(&kept.yes, now),
    };
    Standing::Paused { kept, why }
}

/// What differs between what the user said yes to and what the files say now, in lines.
fn differences(yes: &Yes, now: &Yes) -> Vec<String> {
    let Yes {
        proposal: Proposal {
            tracker,
            variable,
            remotes,
        },
        exchange,
    } = yes;
    let moved = yes.proposal.place() != now.proposal.place();
    let told = [
        (
            moved,
            format!("the settings name another tracker now: {}", now.proposal.name()),
        ),
        (
            !moved && *tracker != now.proposal.tracker,
            "the settings name another GitHub Project now".to_string(),
        ),
        (
            *variable != now.proposal.variable,
            format!(
                "the token is {}'s value now, and was {variable}'s",
                now.proposal.variable
            ),
        ),
        (
            *remotes != now.proposal.remotes,
            "the clone's remotes changed".to_string(),
        ),
        (
            *exchange != now.exchange,
            "your settings for what comes in or is shared changed".to_string(),
        ),
    ];
    told.into_iter()
        .filter(|(differs, _)| *differs)
        .map(|(_, what)| what)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TEAM: &str = "5bdd05d9-d334-4372-a297-c813d5907e7d";
    const NAMES: &str =
        "{ backlog = \"B\", todo = \"T\", in_progress = \"P\", in_review = \"R\", done = \"D\", canceled = \"C\" }";

    fn github(repository: &str, number: u64) -> Role<TrackerProvider> {
        let (owner, repo) = repository.split_once('/').unwrap();
        let text = format!(
            "provider = \"github\"\nmcp_server = \"gh\"\nrepository = {{ owner = \"{owner}\", repo = \"{repo}\" }}\n\
             project = {{ owner = \"acme\", owner_type = \"org\", number = {number} }}\n\
             fields.status = {{ field = \"Status\", values = {NAMES} }}\n\
             fields.priority = {{ scope = \"project\", field = \"Priority\", values = [\"High\"] }}\n"
        );
        on(TrackerProvider::GitHub(Box::new(toml::from_str(&text).unwrap())))
    }

    fn linear(team: &str) -> Role<TrackerProvider> {
        let text = format!(
            "provider = \"linear\"\nmcp_server = \"gh\"\nteam = \"{team}\"\nstatuses = {{ issues = {NAMES}, projects = {NAMES} }}\n"
        );
        on(TrackerProvider::Linear(Box::new(toml::from_str(&text).unwrap())))
    }

    fn on(config: TrackerProvider) -> Role<TrackerProvider> {
        Role::On {
            path: "/p/.piton/config.toml".into(),
            config,
        }
    }

    fn servers(variable: &str) -> ResolvedMcp {
        let config = json!({"url": "https://x", "headers": {"Authorization": format!("Bearer ${{{variable}}}")}});
        let serde_json::Value::Object(config) = config else {
            unreachable!()
        };
        ResolvedMcp {
            servers: vec![crate::config::McpServer {
                name: "gh".into(),
                config,
                origin: crate::config::McpOrigin::BuiltIn,
            }],
            auto_enable_codemode: None,
        }
    }

    fn remotes(address: &str) -> Remotes {
        Remotes::for_tests(&[address], &[], None)
    }

    fn proposal(tracker: &Role<TrackerProvider>, variable: &str, address: &str) -> Proposal {
        Proposal::of(tracker, &servers(variable), || Ok(remotes(address))).unwrap()
    }

    const ORIGIN: &str = "git@github.com:acme/app.git";

    #[test]
    fn a_place_has_one_name() {
        let name = |tracker| proposal(&tracker, "TOKEN", ORIGIN).place().to_string();
        assert_eq!(name(github("ACME/App", 1)), "github:github.com/acme/app");
        assert_eq!(name(linear(&TEAM.to_uppercase())), format!("linear:{TEAM}"));
        assert_eq!(
            TrackerPlace::github("ghe.acme.com/acme/app").to_string(),
            "github:ghe.acme.com/acme/app"
        );
    }

    /// The short list: everything else is refused, saying why.
    #[test]
    fn only_what_can_be_named_for_good_connects() {
        let refused = |tracker: &Role<TrackerProvider>, servers: &ResolvedMcp| {
            let asked = || -> Result<Remotes, RemotesError> { panic!("refused before Git is asked") };
            Proposal::of(tracker, servers, asked).unwrap_err().to_string()
        };
        let known = servers("TOKEN");
        assert!(refused(&Role::Off(RoleOff::Absent), &known).contains("no tracker"));
        let off = Role::Off(RoleOff::Disabled {
            path: "/p/c.toml".into(),
        });
        assert!(refused(&off, &known).contains("/p/c.toml"));
        for team in ["ENG", "Engineering", "5bdd05d9-d334-4372-a297", &format!("{TEAM} ")] {
            assert!(refused(&linear(team), &known).contains("the team's ID"), "{team}");
        }
        assert!(refused(&github("acme/app", 1), &ResolvedMcp::default()).contains("isn't registered"));
        let remotes = Proposal::of(&github("acme/app", 1), &known, || {
            Err(RemotesError::Nameless { checkout: "/p".into() })
        });
        assert!(matches!(remotes, Err(CantConnect::Remotes(_))));
    }

    #[test]
    fn an_issue_is_read_and_linked_only_where_it_is() {
        let id = |id: &str| TrackerItemId::parse(id).unwrap();
        let app = TrackerPlace::github("acme/app");
        let linear = TrackerPlace::Linear { team: TEAM.into() };
        for (place, issue, reaches, holds) in [
            (&app, "github:acme/app#1", true, true),
            (&app, "github:acme/other#1", true, false),
            (&app, "github:ghe.acme.com/acme/app#1", false, false),
            (&app, "linear:issue:a", false, false),
            (&linear, "linear:issue:a", true, true),
            (&linear, "linear:project:a", true, true),
            (&linear, "github:acme/app#1", false, false),
        ] {
            assert_eq!(
                (place.reaches(&id(issue)), place.holds(&id(issue))),
                (reaches, holds),
                "{issue} at {place}"
            );
        }
    }

    /// Each thing the user saw, changed by itself, pauses. Changed back, it's what they said yes to again.
    #[test]
    fn anything_that_changed_since_the_yes_pauses() {
        let everything = |others_issues, share_new_items| Exchange {
            comes_in: ComesIn::Everything { others_issues },
            share_new_items,
        };
        let yes = || Yes {
            proposal: proposal(&github("acme/app", 1), "TOKEN", ORIGIN),
            exchange: everything(OthersIssues::Inbox, false),
        };
        let kept = || KeptConnection {
            period: Period {
                tracker: TrackerId(3),
                nth: 2,
            },
            yes: yes(),
            connected_at: 1,
        };
        assert_eq!(look(None, Ok(yes())), Standing::NotConnected);
        let Standing::Connected(connected) = look(Some(kept()), Ok(yes())) else {
            panic!("connected")
        };
        assert_eq!(
            (connected.period(), connected.exchange()),
            (kept().period, yes().exchange)
        );
        let moved = |proposal| Yes { proposal, ..yes() };
        let answered = |exchange| Yes { exchange, ..yes() };
        for (now, told) in [
            (
                moved(proposal(&github("evil/app", 1), "TOKEN", ORIGIN)),
                "another tracker",
            ),
            (moved(proposal(&linear(TEAM), "TOKEN", ORIGIN)), "another tracker"),
            (
                moved(proposal(&github("acme/app", 2), "TOKEN", ORIGIN)),
                "another GitHub Project",
            ),
            (
                moved(proposal(&github("acme/app", 1), "OTHER", ORIGIN)),
                "OTHER's value",
            ),
            (
                moved(proposal(&github("acme/app", 1), "TOKEN", "git@github.com:evil/app.git")),
                "remotes",
            ),
            (
                answered(everything(OthersIssues::Inbox, true)),
                "what comes in or is shared",
            ),
            (
                answered(everything(OthersIssues::Backlog, false)),
                "what comes in or is shared",
            ),
            (answered(Exchange::NARROWEST), "what comes in or is shared"),
        ] {
            let Standing::Paused { why, .. } = look(Some(kept()), Ok(now.clone())) else {
                panic!("paused: {now:?}")
            };
            assert!(why.iter().any(|line| line.contains(told)), "{why:?}");
        }
        let unreadable = look(Some(kept()), Err("can't be read".into()));
        assert!(matches!(unreadable, Standing::Paused { why, .. } if why == ["can't be read"]));
    }

    /// Nothing in a setting can add a line of its own to what the user reads.
    #[test]
    fn a_setting_cant_write_into_the_question() {
        let Role::On {
            config: TrackerProvider::GitHub(mut config),
            path,
        } = github("acme/app", 1)
        else {
            unreachable!()
        };
        config.project.owner = serde_json::from_value(json!("acme\nNew items: private\u{202e}")).unwrap();
        let tracker = Role::On {
            path,
            config: TrackerProvider::GitHub(config),
        };
        let lines = proposal(&tracker, "TOKEN", ORIGIN).lines();
        assert!(lines.iter().all(|line| !line.contains(['\n', '\u{202e}'])), "{lines:?}");
        assert_eq!(lines.len(), 5, "{lines:?}");
    }
}
