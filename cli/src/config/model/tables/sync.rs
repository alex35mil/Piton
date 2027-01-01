//! `[sync]`: what comes in from a project's connected tracker, and whether new items are shared there. Only the user's
//! own files answer it, since it decides what's published: in any other file it's ignored, with a warning, and not even
//! read. What they answer counts once the user connected the project with exactly that (`crate::tracker::connection`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Rule, TableValue, present};
use crate::{
    config::model::{grants::Owner, paths::Sharing},
    tracker::connection::{ComesIn, Exchange},
};

/// What's exchanged with the project's connected tracker. Only your own files count: the global ones, a folder's above
/// the project that is in no Git repository, and the project's `config.local.toml`. Anywhere else it's ignored with a
/// warning. Connect with `piton tracker connect`, which asks and writes this. When a value changes later, the connection
/// pauses until you connect again. Nothing is read or sent yet.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncTable {
    /// What comes in from the tracker: `everything`, `assigned-to-me`, or `picked` (only the issues you bring in
    /// yourself). Unset: `picked`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bring_in: Option<BringIn>,
    /// Whether new items are shared on the tracker: `true` or `false`. Unset: `false`, so an item stays in Piton until you
    /// share it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_new_items: Option<bool>,
    /// Where other people's issues go when everything comes in: `inbox` (they wait for you to accept or decline them) or
    /// `backlog`. Unset: `inbox`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others_issues: Option<OthersIssues>,
}

/// What comes in: `everything`, `assigned-to-me`, or `picked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BringIn {
    Everything,
    AssignedToMe,
    Picked,
}

/// Where others' issues go: `inbox` or `backlog`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum OthersIssues {
    Inbox,
    Backlog,
}

impl TableValue for SyncTable {
    fn ruled_keys(&self) -> Vec<(&'static str, Rule)> {
        present(
            Rule::KNOWN_USERS_OWN,
            &[
                ("sync.bring_in", self.bring_in.is_some()),
                ("sync.share_new_items", self.share_new_items.is_some()),
                ("sync.others_issues", self.others_issues.is_some()),
            ],
        )
    }
}

impl SyncTable {
    /// The table that answers exactly `exchange`.
    pub fn answering(exchange: &Exchange) -> Self {
        let (bring_in, others_issues) = match exchange.comes_in {
            ComesIn::Everything { others_issues } => (BringIn::Everything, Some(others_issues)),
            ComesIn::AssignedToMe => (BringIn::AssignedToMe, None),
            ComesIn::Picked => (BringIn::Picked, None),
        };
        Self {
            bring_in: Some(bring_in),
            share_new_items: Some(exchange.share_new_items),
            others_issues,
        }
    }
}

/// `[sync]` resolved: the answers of the user's own files, the nearest for each key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncSettings {
    pub exchange: Exchange,
    /// The file each answer is from, in the order of the keys. None for one that's unset.
    pub set_in: SetIn,
    /// Files that hold `[sync]` and don't count.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<Ignored>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SetIn {
    pub bring_in: Option<PathBuf>,
    pub share_new_items: Option<PathBuf>,
    pub others_issues: Option<PathBuf>,
}

/// A file whose `[sync]` doesn't count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ignored {
    pub path: PathBuf,
    pub why: NotYours,
}

/// Why a file isn't known to be the user's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotYours {
    /// The repository's `config.toml`.
    Committed,
    /// A `config.local.toml` that came with the repository.
    CameWithRepository,
    /// A folder above the project whose settings are in a Git repository.
    InRepository,
    /// A link, or a project without Git.
    CantTell,
}

impl NotYours {
    /// Why `[sync]` of a file of `owner`'s doesn't count; none when it does.
    pub fn of(owner: &Owner, sharing: Sharing) -> Option<Self> {
        match (owner, sharing) {
            (Owner::User, _) => None,
            (Owner::Unverified, _) => Some(NotYours::CantTell),
            (Owner::Folder(_), _) => Some(NotYours::InRepository),
            (Owner::Repository(_), Sharing::Shared) => Some(NotYours::Committed),
            (Owner::Repository(_), Sharing::Local) => Some(NotYours::CameWithRepository),
        }
    }
}

impl std::fmt::Display for Ignored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self.why {
            NotYours::Committed => "it's the repository's file",
            NotYours::CameWithRepository => "the file came with the repository",
            NotYours::InRepository => "the folder's settings are in a Git repository",
            NotYours::CantTell => "Piton can't tell that the file is yours",
        };
        write!(
            f,
            "[sync] in {} is ignored: {why}, and only your own files may say what's shared. Put it in the project's \
             config.local.toml or your global config.toml",
            self.path.display()
        )
    }
}

impl SyncSettings {
    /// The answers in `parts`, the user's own files in merge order (farthest first).
    pub fn decide(parts: impl IntoIterator<Item = (SyncTable, PathBuf)>, ignored: Vec<Ignored>) -> Self {
        let mut answers = SyncTable::default();
        let mut set_in = SetIn::default();
        for (table, path) in parts {
            let SyncTable {
                bring_in,
                share_new_items,
                others_issues,
            } = table;
            if bring_in.is_some() {
                (answers.bring_in, set_in.bring_in) = (bring_in, Some(path.clone()));
            }
            if share_new_items.is_some() {
                (answers.share_new_items, set_in.share_new_items) = (share_new_items, Some(path.clone()));
            }
            if others_issues.is_some() {
                (answers.others_issues, set_in.others_issues) = (others_issues, Some(path));
            }
        }
        let comes_in = match answers.bring_in {
            Some(BringIn::Everything) => ComesIn::Everything {
                others_issues: answers.others_issues.unwrap_or(OthersIssues::Inbox),
            },
            Some(BringIn::AssignedToMe) => ComesIn::AssignedToMe,
            Some(BringIn::Picked) | None => ComesIn::Picked,
        };
        Self {
            exchange: Exchange {
                comes_in,
                share_new_items: answers.share_new_items.unwrap_or(false),
            },
            set_in,
            ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(files: &[&str]) -> Exchange {
        let parts = files
            .iter()
            .map(|text| (toml::from_str(text).unwrap(), PathBuf::from("/f")));
        SyncSettings::decide(parts, Vec::new()).exchange
    }

    #[test]
    fn unset_is_the_narrowest() {
        assert_eq!(decide(&[]), Exchange::NARROWEST);
        assert_eq!(
            decide(&["others_issues = \"backlog\""]),
            Exchange::NARROWEST,
            "it matters only when everything comes in"
        );
        let everything = decide(&["bring_in = \"everything\""]);
        assert_eq!(
            everything,
            Exchange {
                comes_in: ComesIn::Everything {
                    others_issues: OthersIssues::Inbox
                },
                share_new_items: false
            }
        );
    }

    #[test]
    fn each_keys_nearest_file_wins() {
        let global = "bring_in = \"everything\"\nshare_new_items = true\nothers_issues = \"backlog\"";
        assert_eq!(
            decide(&[global, "share_new_items = false"]),
            Exchange {
                comes_in: ComesIn::Everything {
                    others_issues: OthersIssues::Backlog
                },
                share_new_items: false
            }
        );
        assert_eq!(decide(&[global, "bring_in = \"picked\""]).comes_in, ComesIn::Picked);
    }

    /// What connecting writes is read back as the same answers, whatever farther files say.
    #[test]
    fn a_table_answers_exactly_its_exchange() {
        let farther: SyncTable =
            toml::from_str("bring_in = \"everything\"\nshare_new_items = true\nothers_issues = \"backlog\"").unwrap();
        let everything = |others_issues| ComesIn::Everything { others_issues };
        for comes_in in [
            everything(OthersIssues::Inbox),
            everything(OthersIssues::Backlog),
            ComesIn::AssignedToMe,
            ComesIn::Picked,
        ] {
            for share_new_items in [true, false] {
                let exchange = Exchange {
                    comes_in,
                    share_new_items,
                };
                let parts = [
                    (farther.clone(), PathBuf::from("/far")),
                    (SyncTable::answering(&exchange), PathBuf::from("/near")),
                ];
                assert_eq!(SyncSettings::decide(parts, Vec::new()).exchange, exchange);
            }
        }
    }
}
