//! A tracker item's identity ([`TrackerItemId`]) and its facts as last seen ([`TrackerItem`]): what sessions, drafts, workers,
//! and the relations name an item by.

use serde::{Deserialize, Serialize};

use crate::config::tables::integration::GitHubHost;

/// A tracker item's stable ID: `github:<owner>/<repo>#<n>` (an issue, or an incoming pull request, which shares the
/// repository's numbers), with the server before the owner when it isn't github.com
/// (`github:ghe.acme.com/<owner>/<repo>#<n>`), `linear:issue:<uuid>`, or `linear:project:<uuid>`. GitHub's owner and repository names are
/// case-insensitive, so they're kept lowercased: two IDs for one item are equal. Serialized as its stable form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum TrackerItemId {
    GitHub {
        host: Box<GitHubHost>,
        owner: String,
        repo: String,
        number: u64,
    },
    LinearIssue {
        id: String,
    },
    LinearProject {
        id: String,
    },
}

/// A string that isn't an item's stable ID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} isn't a tracker item ID (github:[<host>/]<owner>/<repo>#<n>, linear:issue:<id>, linear:project:<id>)")]
pub struct InvalidTrackerItemId(pub String);

impl TrackerItemId {
    /// The item `id` names, in its canonical form; `None` for anything else.
    pub fn parse(id: &str) -> Option<Self> {
        if let Some(rest) = id.strip_prefix("github:") {
            let (repository, number) = rest.rsplit_once('#')?;
            let (host, owner, repo) = hosted_name(repository)?;
            let number: u64 = number.parse().ok().filter(|n| *n > 0)?;
            return Some(TrackerItemId::GitHub {
                host: Box::new(host),
                owner,
                repo,
                number,
            });
        }
        let linear = |id: &str| (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| id.to_string());
        if let Some(id) = id.strip_prefix("linear:issue:") {
            return Some(TrackerItemId::LinearIssue { id: linear(id)? });
        }
        let id = id.strip_prefix("linear:project:")?;
        Some(TrackerItemId::LinearProject { id: linear(id)? })
    }
}

impl std::fmt::Display for TrackerItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrackerItemId::GitHub {
                host,
                owner,
                repo,
                number,
            } => write!(f, "github:{}#{number}", hosted(host, owner, repo)),
            TrackerItemId::LinearIssue { id } => write!(f, "linear:issue:{id}"),
            TrackerItemId::LinearProject { id } => write!(f, "linear:project:{id}"),
        }
    }
}

impl TrackerItemId {
    /// Whether the workflows' tools can work on it: they reach github.com and Linear, no other server yet.
    pub fn workflows_reach(&self) -> bool {
        match self {
            TrackerItemId::GitHub { host, .. } => host.is_github_com(),
            TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. } => true,
        }
    }
}

/// `<owner>/<repo>` on github.com, `<host>/<owner>/<repo>` on another server: its host and names, lowercased (GitHub's names
/// are case-insensitive).
pub(super) fn hosted_name(name: &str) -> Option<(GitHubHost, String, String)> {
    let part = |part: &str| {
        (!part.is_empty() && !part.contains(['/', '#']) && !part.contains(char::is_whitespace))
            .then(|| part.to_lowercase())
    };
    let (rest, repo) = name.rsplit_once('/')?;
    let (host, owner) = match rest.split_once('/') {
        Some((host, owner)) => (GitHubHost::parse(host).ok()?, owner),
        None => (GitHubHost::default(), rest),
    };
    Some((host, part(owner)?, part(repo)?))
}

/// A repository's name as [`hosted_name`] reads it: github.com's has no host, the others' do, so the same name on two
/// servers is never one repository.
pub(super) fn hosted(host: &GitHubHost, owner: &str, repo: &str) -> String {
    match host.is_github_com() {
        true => format!("{owner}/{repo}"),
        false => format!("{host}/{owner}/{repo}"),
    }
}

impl std::str::FromStr for TrackerItemId {
    type Err = InvalidTrackerItemId;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        TrackerItemId::parse(id).ok_or_else(|| InvalidTrackerItemId(id.to_string()))
    }
}

impl TryFrom<String> for TrackerItemId {
    type Error = InvalidTrackerItemId;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        id.parse()
    }
}

impl From<TrackerItemId> for String {
    fn from(id: TrackerItemId) -> Self {
        id.to_string()
    }
}

/// A tracker item's facts as last seen: what a session was created for, what a worker is named from, and what the
/// relations show. Reference, title, and URL are whatever its last mention carried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerItem {
    pub id: TrackerItemId,
    /// `#12` or `ENG-12`; none for a Linear Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    /// Its page on the tracker, when the mention knew it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// An item with its last-known Status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackerItemView {
    #[serde(flatten)]
    pub item: TrackerItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<super::Kept<super::TrackerItemStatus>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse_to_one_canonical_form() {
        let id = TrackerItemId::parse("github:ACME/App#12").unwrap();
        assert_eq!(
            id,
            TrackerItemId::GitHub {
                host: Box::default(),
                owner: "acme".into(),
                repo: "app".into(),
                number: 12
            }
        );
        assert_eq!(id.to_string(), "github:acme/app#12");
        assert_eq!(TrackerItemId::parse("github:acme/app#12"), Some(id.clone()));
        // github.com is never written; another server always is.
        assert_eq!(TrackerItemId::parse("github:github.com/acme/app#12"), Some(id.clone()));
        let enterprise = TrackerItemId::parse("github:GHE.acme.com/ACME/App#12").unwrap();
        assert_eq!(enterprise.to_string(), "github:ghe.acme.com/acme/app#12");
        assert_ne!(enterprise, id, "the same name on another server");
        assert_eq!(
            TrackerItemId::parse("linear:issue:9f1c-uuid").unwrap().to_string(),
            "linear:issue:9f1c-uuid"
        );
        assert_eq!(
            TrackerItemId::parse("linear:project:Ab-1"),
            Some(TrackerItemId::LinearProject { id: "Ab-1".into() }),
            "Linear IDs keep their case"
        );
        for bad in [
            "",
            "pr:whatever",
            "github:acme#12",
            "github:acme/app#0",
            "github:acme/app#x",
            "github:/app#1",
            "github:a_b/b/c#1",
            "github:ghe.acme.com/a/b/c#1",
            "github:ghe.acme.com//app#1",
            "linear:issue:",
            "linear:project:a b",
            "linear:team:x",
        ] {
            assert_eq!(TrackerItemId::parse(bad), None, "{bad}");
        }
    }

    /// The JSON form is the one sessions and drafts already stored: an ID string, a reference, a title.
    #[test]
    fn tracker_items_keep_their_json_form() {
        let stored = r##"{"id":"github:o/r#1","reference":"#1","title":"Fix login"}"##;
        let item: TrackerItem = serde_json::from_str(stored).unwrap();
        assert_eq!(item.id.to_string(), "github:o/r#1");
        assert_eq!(item.url, None);
        assert_eq!(serde_json::to_string(&item).unwrap(), stored);
        let refused = serde_json::from_str::<TrackerItem>(r#"{"id":"nope","title":"x"}"#).unwrap_err();
        assert!(refused.to_string().contains("isn't a tracker item ID"), "{refused}");
    }
}
