//! What a project's files propose and only the user can agree to: another server than github.com for its tracker or forge,
//! a forge repository that isn't the one the clone's remotes point at, another way for work to land, and a tracker to
//! connect. The last one's yes is kept with the connection (`crate::tracker::connection`), since only the newest counts.
//!
//! No file proves who wrote it, so every one of them only proposes, wherever it is. An answer is for a [`Subject`]: a
//! snapshot of everything the question showed, compared whole. When any of it changes, it's another subject, and the
//! user is asked anew. Nothing is sent before that: a client for GitHub can only be made from an [`Agreed`], which only
//! [`Service::agree`] gives, with the server, the repository, and the token's variable that were checked.
//!
//! `daemon/agreements.rs` asks and records, `state/agreements.rs` is the table, `agent/agreement_question.rs` the question
//! in a session, and `commands/agreements.rs` the command.

pub mod remotes;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use self::remotes::Remotes;
use crate::{
    config::tables::{
        integration::{GitHubHost, Repository},
        shipping::{Landing, ProposedLanding, Shipping},
    },
    project::identity::ProjectId,
    relations,
    tracker::connection::Proposal,
};

/// What needs an answer, as the question shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    /// Where a role's token goes, and for the forge the project's work.
    Service(Service),
    /// How work lands, in the repository whose remotes these are.
    Landing { lands_by: Landing, remotes: Remotes },
    /// The tracker the project can be connected to. Only a no to it is kept as an agreement.
    Connection(Proposal),
}

/// What a project uses a server for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Tracker,
    Forge,
}

/// A role's server, as the project's files set it up now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    role: Role,
    host: GitHubHost,
    repository: Repository,
    /// The environment variable whose value is the token.
    variable: String,
    /// Where the clone's remotes lead: for a forge compared with its repository, and for both what tells this repository from
    /// another put in its place.
    remotes: Remotes,
}

/// The user's answer to a subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allowed,
    Denied,
}

/// Where a subject stands in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Allowed,
    Denied,
    Undecided,
}

impl From<Option<Answer>> for Standing {
    fn from(answer: Option<Answer>) -> Self {
        match answer {
            Some(Answer::Allowed) => Standing::Allowed,
            Some(Answer::Denied) => Standing::Denied,
            None => Standing::Undecided,
        }
    }
}

/// A server the daemon may send a token to: github.com, or what the user agreed to. Made only by [`Service::agree`], and by
/// [`Agreed::tracker_on_github_com`], which can name no other server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    host: GitHubHost,
    repository: relations::Repository,
    variable: String,
}

impl Agreed {
    /// A tracker on github.com takes no answer, wherever the clone's remotes lead: issues often live elsewhere.
    pub fn tracker_on_github_com(repository: &Repository, variable: &str) -> Self {
        let host = GitHubHost::default();
        Self {
            repository: relations::Repository::on(&host, repository),
            host,
            variable: variable.into(),
        }
    }

    pub fn host(&self) -> &GitHubHost {
        &self.host
    }

    /// The repository on that server that was checked with it.
    pub fn repository(&self) -> &relations::Repository {
        &self.repository
    }

    pub fn variable(&self) -> &str {
        &self.variable
    }

    #[cfg(test)]
    pub fn for_tests(host: &str, variable: &str) -> Self {
        Self {
            host: GitHubHost::parse(host).unwrap(),
            repository: relations::Repository::try_from(format!("{host}/o/r")).unwrap(),
            variable: variable.into(),
        }
    }
}

/// Nothing was sent: the user hasn't agreed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotAgreed {
    #[error(
        "Piton hasn't asked you yet whether it may use {what}. Start a session in the project to be asked, or see \
         `piton agreements status`"
    )]
    Undecided { what: String },
    #[error("you didn't allow Piton to use {what}. To change that, see `piton agreements status`")]
    Denied { what: String },
}

impl Service {
    pub fn tracker(host: &GitHubHost, repository: &Repository, variable: &str, remotes: Remotes) -> Self {
        Self {
            role: Role::Tracker,
            host: host.clone(),
            repository: repository.clone(),
            variable: variable.into(),
            remotes,
        }
    }

    pub fn forge(host: &GitHubHost, repository: &Repository, variable: &str, remotes: Remotes) -> Self {
        Self {
            role: Role::Forge,
            ..Self::tracker(host, repository, variable, remotes)
        }
    }

    /// `owner/repo`.
    fn name(&self) -> String {
        format!("{}/{}", self.repository.owner.as_str(), self.repository.repo.as_str())
    }

    /// Whether it takes the user's agreement: a server other than github.com always does, and a forge whose clone has no
    /// remote, or one that points elsewhere.
    pub fn needs_answer(&self) -> bool {
        let elsewhere = match self.role {
            Role::Tracker => false,
            Role::Forge => !self.remotes.all_are_on_github_com(&self.name()),
        };
        !self.host.is_github_com() || elsewhere
    }

    /// The server to use, once the user agreed or needn't: `standing` is what they said to this subject.
    pub fn agree<E>(self, standing: impl FnOnce(&Subject) -> Result<Standing, E>) -> Result<Agreed, E>
    where
        E: From<NotAgreed>,
    {
        let agreed = Agreed {
            host: self.host.clone(),
            repository: relations::Repository::on(&self.host, &self.repository),
            variable: self.variable.clone(),
        };
        if !self.needs_answer() {
            return Ok(agreed);
        }
        let what = format!("{}/{}", self.host, self.name());
        match standing(&Subject::Service(self))? {
            Standing::Allowed => Ok(agreed),
            Standing::Denied => Err(NotAgreed::Denied { what }.into()),
            Standing::Undecided => Err(NotAgreed::Undecided { what }.into()),
        }
    }
}

/// What names `text` on a command line: enough of its hash that nobody can make another with the same.
pub fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Subject {
    /// The snapshot as it's kept and compared. Its fields are in a fixed order.
    pub fn snapshot(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// What names it in `project`: a hash of the whole snapshot, so an answer by it is for exactly what was shown.
    pub fn id(&self, project: ProjectId) -> String {
        short_hash(&format!("{project}\n{}", self.snapshot()))
    }

    /// The question, in one line.
    pub fn title(&self) -> String {
        match self {
            Subject::Service(service) if !service.host.is_github_com() => {
                format!("Let Piton send {} to {}?", service.variable, service.host)
            }
            Subject::Service(service) => {
                format!("Let Piton use {} for pull requests?", service.name())
            }
            Subject::Landing { lands_by, .. } => format!("Land this project's work by {}?", lands_by.describe()),
            Subject::Connection(proposal) => format!("Connect this project to {}?", proposal.name()),
        }
    }

    /// Why it's asked.
    pub fn reason(&self) -> &'static str {
        match self {
            Subject::Service(service) if !service.host.is_github_com() => {
                "The project's files name this server. Whoever runs it gets the token."
            }
            Subject::Service(_) => {
                "The project's files name this repository, and the clone's remotes don't all point at it."
            }
            Subject::Landing { .. } => "A file near the project sets this. A repository can bring such a file along.",
            Subject::Connection(_) => {
                "The project's files name this tracker. What you share appears there, for everyone who can read it."
            }
        }
    }

    /// Everything an answer covers.
    pub fn lines(&self) -> Vec<String> {
        match self {
            Subject::Service(service) => {
                let role = match service.role {
                    Role::Tracker => "tracker",
                    Role::Forge => "forge",
                };
                let mut lines = vec![
                    format!("Used as: the {role}"),
                    format!("Server: {}", service.host),
                    format!("Repository: {}", service.name()),
                    format!("Token: the value of {}", service.variable),
                ];
                lines.extend(service.remotes.describe());
                lines
            }
            Subject::Landing { lands_by, remotes } => {
                let mut lines = vec![format!("Work lands by: {}", lands_by.describe())];
                lines.extend(remotes.describe());
                lines
            }
            Subject::Connection(proposal) => proposal.lines(),
        }
    }
}

/// The other way for work to land that a file near the project proposes. `remotes` are read only when there is one.
pub fn proposed_landing<E>(
    shipping: &Shipping,
    remotes: impl FnOnce() -> Result<Remotes, E>,
) -> Result<Option<Subject>, E> {
    let subject = |proposed: &ProposedLanding| {
        Ok(Subject::Landing {
            lands_by: proposed.lands_by,
            remotes: remotes()?,
        })
    };
    shipping.proposed.as_ref().map(subject).transpose()
}

/// How work lands, given what the user said to [`proposed_landing`].
pub fn landing(shipping: &Shipping, standing: Standing) -> Landing {
    match (&shipping.proposed, standing) {
        (Some(proposed), Standing::Allowed) => proposed.lands_by,
        (Some(_), Standing::Denied | Standing::Undecided) | (None, _) => shipping.lands_by,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(owner: &str) -> Repository {
        serde_json::from_value(serde_json::json!({"owner": owner, "repo": "app"})).unwrap()
    }

    fn service(role: Role, host: &str, remotes: &[&str]) -> Service {
        let (host, repository) = (GitHubHost::parse(host).unwrap(), repository("acme"));
        let remotes = Remotes::for_tests(remotes, &[], None);
        match role {
            Role::Tracker => Service::tracker(&host, &repository, "GITHUB_TOKEN", remotes),
            Role::Forge => Service::forge(&host, &repository, "GITHUB_TOKEN", remotes),
        }
    }

    fn agree(service: Service, standing: Standing) -> Result<Agreed, NotAgreed> {
        service.agree(|_| Ok(standing))
    }

    #[test]
    fn the_ordinary_project_is_never_asked() {
        let unasked = |service: Service| service.agree::<NotAgreed>(|subject| panic!("asked about {subject:?}"));
        for remote in [
            "git@github.com:acme/app.git",
            "https://github.com/ACME/App",
            "ssh://git@github.com/acme/app.git",
        ] {
            let agreed = unasked(service(Role::Forge, "github.com", &[remote, remote])).unwrap();
            assert_eq!(
                (agreed.host().to_string().as_str(), agreed.variable()),
                ("github.com", "GITHUB_TOKEN")
            );
        }
        // Issues may live in another repository.
        assert!(unasked(service(Role::Tracker, "github.com", &[])).is_ok());
    }

    #[test]
    fn another_server_or_repository_takes_a_yes() {
        for doubtful in [
            // A remote that agrees with the setting vouches for nothing: both can come from the same server.
            service(Role::Forge, "ghe.acme.com", &["git@ghe.acme.com:acme/app.git"]),
            service(Role::Tracker, "ghe.acme.com", &[]),
            service(Role::Forge, "github.com", &["git@github.com:me/app.git"]),
            service(Role::Forge, "github.com", &[]),
            // Only the push address leads elsewhere.
            service(
                Role::Forge,
                "github.com",
                &["git@github.com:acme/app.git", "git@evil.example:acme/app.git"],
            ),
        ] {
            assert!(doubtful.needs_answer(), "{doubtful:?}");
            assert!(agree(doubtful.clone(), Standing::Allowed).is_ok());
            assert!(matches!(
                agree(doubtful.clone(), Standing::Undecided),
                Err(NotAgreed::Undecided { .. })
            ));
            assert!(matches!(
                agree(doubtful, Standing::Denied),
                Err(NotAgreed::Denied { .. })
            ));
        }
    }

    /// Anything that changes makes another subject: an earlier yes isn't for it.
    #[test]
    fn a_subject_is_everything_that_was_shown() {
        let base = service(Role::Forge, "ghe.acme.com", &["https://ghe.acme.com/acme/app"]);
        let id = |service: &Service, project: u64| Subject::Service(service.clone()).id(ProjectId(project));
        let mut others = vec![
            service(Role::Tracker, "ghe.acme.com", &["https://ghe.acme.com/acme/app"]),
            service(Role::Forge, "ghe.acme.com:8443", &["https://ghe.acme.com/acme/app"]),
            service(Role::Forge, "ghe.acme.com", &["http://ghe.acme.com/acme/app"]),
            service(Role::Forge, "ghe.acme.com", &["https://ghe.acme.com:8443/acme/app"]),
            service(Role::Forge, "ghe.acme.com", &["https://ghe.acme.com/acme/other"]),
            service(Role::Forge, "ghe.acme.com", &[]),
        ];
        others.push(Service {
            variable: "AWS_SECRET_ACCESS_KEY".into(),
            ..base.clone()
        });
        others.push(Service {
            repository: repository("evil"),
            ..base.clone()
        });
        let own = "https://ghe.acme.com/acme/app";
        for remotes in [
            // Pushing instead of fetching, a worker without a remote, and one with more of the same.
            Remotes::for_tests(&[], &[own], None),
            Remotes::for_tests(&[own], &[], Some(("fix", &[]))),
            Remotes::for_tests(&[own], &[], Some(("fix", &[own, own]))),
        ] {
            others.push(Service {
                remotes,
                ..base.clone()
            });
        }
        for other in &others {
            assert_ne!(id(other, 1), id(&base, 1), "{other:?}");
        }
        assert_ne!(id(&base, 1), id(&base, 2), "another project");
        // A tracker's answer isn't another repository's either, though its remotes are compared with nothing.
        let tracker = |remote| service(Role::Tracker, "ghe.acme.com", &[remote]);
        assert_ne!(id(&tracker(own), 1), id(&tracker("https://ghe.acme.com/evil/app"), 1));
        // Neither can exist, or be read back, without saying where the clone's remotes lead.
        let mut bare: serde_json::Value = serde_json::from_str(&Subject::Service(base.clone()).snapshot()).unwrap();
        bare.as_object_mut().unwrap().remove("remotes");
        assert!(serde_json::from_value::<Subject>(bare).is_err());
        assert_eq!(id(&base, 1), id(&base.clone(), 1));
        let kept: Subject = serde_json::from_str(&Subject::Service(base.clone()).snapshot()).unwrap();
        assert_eq!(kept, Subject::Service(base));
    }

    #[test]
    fn work_lands_as_proposed_only_after_a_yes() {
        let shipping = Shipping {
            lands_by: Landing::PullRequest,
            proposed: Some(crate::config::tables::shipping::ProposedLanding {
                lands_by: Landing::CommitsOnTarget,
                path: "/p/.piton/config.toml".into(),
            }),
        };
        assert_eq!(landing(&shipping, Standing::Allowed), Landing::CommitsOnTarget);
        for no in [Standing::Undecided, Standing::Denied] {
            assert_eq!(landing(&shipping, no), Landing::PullRequest);
        }
    }
}
