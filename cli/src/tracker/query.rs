//! What a search's text asks for: words, or a pasted link to one item. Each provider reads its own reference syntax
//! (`#12`, `ENG-12`) from the words, as a bare reference can be ordinary text for the other one (`UTF-8`); a link
//! names its provider by its host, so it's read here once.

/// A search's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query<'a> {
    /// Words, or a provider's reference.
    Text(&'a str),
    /// A link to one item.
    Link(Link),
}

use crate::{
    address::{Address, Website},
    config::tables::integration::GitHubHost,
};

/// A link to one item, as a tracker's or forge's web page has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// An issue or pull request on GitHub: `github.com/<owner>/<repo>/issues/<n>`, `…/pull/<n>`, or a Project's item
    /// pane (`?issue=<owner>|<repo>|<n>`, which doesn't say which of the two it is).
    GitHub {
        host: GitHubHost,
        /// `owner/repo`.
        repository: String,
        number: u64,
        kind: GitHubKind,
    },
    /// A GitHub Project item's pane by the board item's ID (`…/projects/<n>/…?pane=issue&itemId=<id>`, as the board's
    /// own links have it): which issue or pull request it is takes a read of the board.
    GitHubBoardItem(BoardItem),
    /// `linear.app/<workspace>/issue/<ENG-12>/<slug>`: the identifier, uppercase.
    LinearIssue(String),
    /// `linear.app/<workspace>/project/<slug>-<slug id>`: the slug ID, which Linear's `project(id:)` accepts.
    LinearProject(String),
}

/// A board item named by its board (`users` or `orgs`, the owner's login, the Project's number) and its numeric ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardItem {
    pub host: GitHubHost,
    pub owner_type: crate::config::tables::tracker::OwnerType,
    pub owner: String,
    pub project: u64,
    pub item_id: u64,
}

impl BoardItem {
    /// Whether it's on the configured board of `host` (owners compare ignoring case, as GitHub's logins do).
    pub fn on(&self, host: &GitHubHost, board: &crate::config::tables::tracker::GitHubProject) -> bool {
        self.host == *host
            && self.owner_type == board.owner_type
            && self.owner.eq_ignore_ascii_case(board.owner.as_str())
            && self.project == board.number.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubKind {
    Issue,
    PullRequest,
    /// A Project item pane: either.
    Either,
}

impl Link {
    /// The server of the issue or pull request it names; none for any other link.
    pub fn host(&self) -> Option<&GitHubHost> {
        match self {
            Link::GitHub { host, .. } => Some(host),
            Link::GitHubBoardItem(_) | Link::LinearIssue(_) | Link::LinearProject(_) => None,
        }
    }

    /// The text a reply names the item by.
    pub fn describe(&self) -> String {
        match self {
            Link::GitHub { repository, number, .. } => format!("{repository}#{number}"),
            Link::GitHubBoardItem(item) => {
                format!("item {} on {}'s Project {}", item.item_id, item.owner, item.project)
            }
            Link::LinearIssue(identifier) => identifier.clone(),
            Link::LinearProject(slug) => format!("Linear Project {slug}"),
        }
    }
}

/// What names `item` for a lookup: its own identity, or for Linear, whose IDs its lists don't take, its reference or page.
pub fn link_to(item: &crate::relations::TrackerItem) -> Option<Link> {
    use crate::relations::TrackerItemId;
    match &item.id {
        TrackerItemId::GitHub {
            host,
            owner,
            repo,
            number,
        } => Some(Link::GitHub {
            host: (**host).clone(),
            repository: format!("{owner}/{repo}"),
            number: *number,
            kind: GitHubKind::Either,
        }),
        TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. } => {
            let reference = item.reference.as_deref().and_then(super::linear::reference);
            // Its page on Linear, never another address the item came with.
            reference.map(Link::LinearIssue).or_else(|| {
                link(item.url.as_deref()?, &[]).filter(|link| match link {
                    Link::LinearIssue(_) | Link::LinearProject(_) => true,
                    Link::GitHub { .. } | Link::GitHubBoardItem(_) => false,
                })
            })
        }
    }
}

/// Reads `text` (trimmed): a link it recognizes, on github.com, Linear, or one of the project's own `hosts`; else words.
pub fn parse<'a>(text: &'a str, hosts: &[GitHubHost]) -> Query<'a> {
    let text = text.trim();
    match link(text, hosts) {
        Some(link) => Query::Link(link),
        None => Query::Text(text),
    }
}

fn link(text: &str, hosts: &[GitHubHost]) -> Option<Link> {
    let Address { server, path, .. } = Address::web(text).ok()?;
    let path = path.split('#').next().unwrap_or(&path);
    let (location, query) = match path.split_once('?') {
        Some((location, query)) => (location, Some(query)),
        None => (path, None),
    };
    let parts: Vec<&str> = location.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(host) = hosts.iter().find(|host| *host.server() == server) {
        return github(host.clone(), &parts, query);
    }
    match server.website()? {
        Website::GitHub => github(GitHubHost::default(), &parts, query),
        Website::Linear => linear(&parts),
    }
}

fn github(host: GitHubHost, parts: &[&str], query: Option<&str>) -> Option<Link> {
    match parts {
        // A Project view with an item's pane open: the item rides in `issue=` (its repository and number) or
        // `itemId=` (the board item, as the board's own links have it).
        [owners @ ("orgs" | "users"), owner, "projects", project, ..] => {
            // `issue=` names the item outright, so it wins when both are there.
            let pairs: Vec<&str> = query?.split('&').collect();
            let Some(value) = pairs.iter().find_map(|pair| pair.strip_prefix("issue=")) else {
                let id = pairs.iter().find_map(|pair| pair.strip_prefix("itemId="))?;
                return Some(Link::GitHubBoardItem(BoardItem {
                    host,
                    owner_type: match *owners {
                        "orgs" => crate::config::tables::tracker::OwnerType::Org,
                        _ => crate::config::tables::tracker::OwnerType::User,
                    },
                    owner: (*owner).to_string(),
                    project: project.parse().ok()?,
                    item_id: id.parse().ok()?,
                }));
            };
            let decoded = value.replace("%7C", "|").replace("%7c", "|");
            let mut fields = decoded.split('|');
            let (owner, repo, number) = (fields.next()?, fields.next()?, fields.next()?);
            (fields.next().is_none() && !owner.is_empty() && !repo.is_empty()).then_some(())?;
            Some(Link::GitHub {
                host,
                repository: format!("{owner}/{repo}"),
                number: number.parse().ok()?,
                kind: GitHubKind::Either,
            })
        }
        [owner, repo, kind @ ("issues" | "pull"), number, ..] => Some(Link::GitHub {
            host,
            repository: format!("{owner}/{repo}"),
            number: number.parse().ok()?,
            kind: match *kind {
                "issues" => GitHubKind::Issue,
                _ => GitHubKind::PullRequest,
            },
        }),
        _ => None,
    }
}

fn linear(parts: &[&str]) -> Option<Link> {
    match parts {
        [_, "issue", identifier, ..] => super::linear::reference(identifier).map(Link::LinearIssue),
        [_, "project", slug, ..] => {
            let id = slug.rsplit('-').next()?;
            (!id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Link::LinearProject(id.into()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Query<'_> {
        super::parse(
            text,
            &["ghe.acme.com", "www.code.acme.com"].map(|host| GitHubHost::parse(host).unwrap()),
        )
    }

    /// A project's own server's links are read, and nobody else's.
    #[test]
    fn links_of_the_projects_own_server() {
        let Query::Link(Link::GitHub { host, repository, .. }) = parse("https://GHE.acme.com/acme/app/issues/5") else {
            panic!("a link")
        };
        assert_eq!(
            (host.to_string().as_str(), repository.as_str()),
            ("ghe.acme.com", "acme/app")
        );
        for other in [
            "https://ghe.other.com/acme/app/issues/5",
            "https://code.acme.com/acme/app/issues/5",
            // The same name isn't yet the same server.
            "https://ghe.acme.com:8443/acme/app/issues/5",
            "http://ghe.acme.com/acme/app/issues/5",
            "https://me@ghe.acme.com/acme/app/issues/5",
        ] {
            assert_eq!(parse(other), Query::Text(other));
        }
        // `www.` is part of a server's name, and means nothing only on the public ones.
        let Query::Link(Link::GitHub { host, .. }) = parse("https://www.code.acme.com/acme/app/issues/5") else {
            panic!("a link")
        };
        assert_eq!(host.to_string(), "www.code.acme.com");
        assert_eq!(
            parse("https://www.github.com/a/b/pull/5"),
            gh("a/b", 5, GitHubKind::PullRequest)
        );
    }

    fn gh(repository: &str, number: u64, kind: GitHubKind) -> Query<'static> {
        Query::Link(Link::GitHub {
            host: GitHubHost::default(),
            repository: repository.into(),
            number,
            kind,
        })
    }

    #[test]
    fn github_links() {
        assert_eq!(
            parse("https://github.com/alex35mil/Piton/issues/497"),
            gh("alex35mil/Piton", 497, GitHubKind::Issue)
        );
        assert_eq!(
            parse(" github.com/alex35mil/Piton/pull/510/files#diff-1 "),
            gh("alex35mil/Piton", 510, GitHubKind::PullRequest)
        );
        assert_eq!(
            parse(
                "https://github.com/users/alex35mil/projects/2/views/1?pane=issue&itemId=9&issue=alex35mil%7CPiton%7C497"
            ),
            gh("alex35mil/Piton", 497, GitHubKind::Either)
        );
        // The board's own link: the item's ID only.
        assert_eq!(
            parse("https://github.com/users/alex35mil/projects/2/views/1?pane=issue&itemId=327373390"),
            Query::Link(Link::GitHubBoardItem(BoardItem {
                host: GitHubHost::default(),
                owner_type: crate::config::tables::tracker::OwnerType::User,
                owner: "alex35mil".into(),
                project: 2,
                item_id: 327373390,
            }))
        );
        // A Project view without an item open, and other pages, are words.
        assert_eq!(
            parse("https://github.com/users/alex35mil/projects/2"),
            Query::Text("https://github.com/users/alex35mil/projects/2")
        );
        assert_eq!(
            parse("https://github.com/alex35mil/Piton"),
            Query::Text("https://github.com/alex35mil/Piton")
        );
    }

    #[test]
    fn linear_links() {
        assert_eq!(
            parse("https://linear.app/acme/issue/eng-12/fix-login"),
            Query::Link(Link::LinearIssue("ENG-12".into()))
        );
        assert_eq!(
            parse("https://linear.app/alex35mil/project/gig-01m3s2h283-workflow-probes-262d3431f23a/overview"),
            Query::Link(Link::LinearProject("262d3431f23a".into()))
        );
    }

    /// An item's page is looked up only where its ID is.
    #[test]
    fn a_linear_items_page_is_linears() {
        let named = |id: &str, url: &str| {
            link_to(&crate::relations::TrackerItem {
                id: id.parse().unwrap(),
                reference: None,
                title: "t".into(),
                url: Some(url.into()),
            })
        };
        let id = "0f0f0f0f-0000-4000-8000-000000000000";
        for id in [format!("linear:project:{id}"), format!("linear:issue:{id}")] {
            let own = named(&id, "https://linear.app/acme/project/probes-262d3431f23a");
            assert_eq!(own, Some(Link::LinearProject("262d3431f23a".into())));
            for other in [
                "https://github.com/o/r/pull/7",
                "https://github.com/users/o/projects/2?pane=issue&itemId=7",
            ] {
                assert_eq!(named(&id, other), None, "{other}");
            }
        }
    }

    #[test]
    fn words_stay_words() {
        assert_eq!(parse("  fix login "), Query::Text("fix login"));
        assert_eq!(parse("#12"), Query::Text("#12"));
        assert_eq!(parse("UTF-8"), Query::Text("UTF-8"));
        assert_eq!(
            parse("https://example.com/issues/1"),
            Query::Text("https://example.com/issues/1")
        );
    }
}
