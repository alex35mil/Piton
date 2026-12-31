//! What a repository's committed `config.toml` grants, and which of it applies.
//!
//! Every entry of that file is a restriction (always applies) or a grant (applies only once the user trusts the
//! repository, `crate::trust`). A grant is named by one canonical line of text, the same each time the file is read:
//! what the trust question shows, what the state database stores, and what `reconfirm = "on-change"` compares.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{
    level::{Level, LevelKind},
    paths::Sharing,
};

/// One granting entry, as one line: `sandbox.filesystem."~/.cargo" = "write"`, `tools.permissions.allow "read"`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GrantEntry(String);

impl GrantEntry {
    /// `<key> = <value>`: a key that holds one value (a map entry, a boolean, the profile).
    pub fn set(key: &str, value: impl Into<toml::Value>) -> Self {
        Self(format!("{key} = {}", value.into()))
    }

    /// `<key> <item>`: one item of a list (a preset, a rule, a command entry).
    pub fn item(key: &str, item: impl Into<toml::Value>) -> Self {
        Self(format!("{key} {}", item.into()))
    }

    /// `<table>.<quoted key> = <value>`: one entry of a map, its key always quoted.
    pub fn entry(table: &str, key: &str, value: &str) -> Self {
        Self::set(&format!("{table}.{}", toml::Value::String(key.into())), value)
    }

    /// Sessions start outside the sandbox: only the user's own files may say so.
    pub fn host_runtime() -> Self {
        Self::set("sessions.defaults.runtime", "host")
    }

    /// A local file of the project that came with its repository: shown among its grants, so an answer covers it.
    pub fn local_file(name: &str) -> Self {
        Self(format!(".piton/{name} comes with the repository"))
    }

    /// What a repository's fnox file says or does, as `launch/fnox_files.rs` words it.
    pub fn fnox(line: String) -> Self {
        Self(line)
    }

    #[cfg(test)]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for GrantEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A repository's grants, sorted.
pub type Grants = BTreeSet<GrantEntry>;

/// Which of a repository's grants a resolution keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "grants", rename_all = "snake_case")]
pub enum GrantFilter {
    /// Every grant: the repository is trusted, and `reconfirm = "never"`.
    All,
    /// Only these: the grants the user trusted (`reconfirm = "on-change"`), or none at all when nothing was trusted
    /// yet (an empty set, so a grant committed later stays out).
    Only(Grants),
    /// No grant: the repository was declined, or isn't decided.
    None,
}

impl GrantFilter {
    pub fn keeps(&self, grant: &GrantEntry) -> bool {
        match self {
            GrantFilter::All => true,
            GrantFilter::Only(grants) => grants.contains(grant),
            GrantFilter::None => false,
        }
    }

    /// Keeps the items of `items` this filter keeps, adding the rest to `left_out`.
    pub(in crate::config) fn retain<T>(
        &self,
        items: &mut Vec<T>,
        name: impl Fn(&T) -> GrantEntry,
        left_out: &mut Vec<GrantEntry>,
    ) {
        items.retain(|item| {
            let grant = name(item);
            let keep = self.keeps(&grant);
            if !keep {
                left_out.push(grant);
            }
            keep
        });
    }

    /// Keeps an optional value this filter keeps (or that isn't a grant), adding a dropped one to `left_out`.
    pub(in crate::config) fn retain_option<T>(
        &self,
        value: &mut Option<T>,
        name: impl Fn(&T) -> Option<GrantEntry>,
        left_out: &mut Vec<GrantEntry>,
    ) {
        if let Some(grant) = value.as_ref().and_then(&name)
            && !self.keeps(&grant)
        {
            left_out.push(grant);
            *value = None;
        }
    }

    /// Keeps the map entries this filter keeps (or that aren't grants), adding the rest to `left_out`.
    pub(in crate::config) fn retain_map<K: Ord, V>(
        &self,
        map: &mut std::collections::BTreeMap<K, V>,
        name: impl Fn(&K, &V) -> Option<GrantEntry>,
        left_out: &mut Vec<GrantEntry>,
    ) {
        map.retain(|key, value| match name(key, value) {
            Some(grant) if !self.keeps(&grant) => {
                left_out.push(grant);
                false
            }
            Some(_) | None => true,
        });
    }
}

/// Whose a settings file is, and with that, which of its grants apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "kept", rename_all = "snake_case")]
pub enum Owner {
    /// The user's own: everything applies.
    User,
    /// A project's local file that can't be told to be the user's: followed, but not for what only the user may set.
    Unverified,
    /// A folder above the project whose settings are in a Git repository: the user's own as far as they trusted it.
    Folder(GrantFilter),
    /// Part of the project's repository: its committed file, or a local file that came with it.
    Repository(GrantFilter),
}

impl Owner {
    /// By the file's place alone, everything kept: for a file checked on its own.
    pub fn by_place(level: LevelKind, sharing: Sharing) -> Self {
        match (level, sharing) {
            (LevelKind::Repository, Sharing::Shared) => Owner::Repository(GrantFilter::All),
            (LevelKind::Global | LevelKind::Parent, Sharing::Shared | Sharing::Local)
            | (LevelKind::Repository, Sharing::Local) => Owner::User,
        }
    }

    /// What the file's grants are filtered with; `None` when they all apply.
    pub fn filter(&self) -> Option<&GrantFilter> {
        match self {
            Owner::User | Owner::Unverified => None,
            Owner::Folder(filter) | Owner::Repository(filter) => Some(filter),
        }
    }

    /// Whether what the file adds as a whole (its MCP servers, a folder's skills) is used.
    pub fn adds(&self) -> bool {
        match self.filter() {
            None | Some(GrantFilter::All | GrantFilter::Only(_)) => true,
            Some(GrantFilter::None) => false,
        }
    }
}

/// Which fnox files a launch follows beside the user's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Approval {
    /// None: nobody was asked, or the user didn't say yes.
    Own,
    /// A repository's, while they hold these contents (`launch/fnox_files.rs`).
    Approved { contents: String },
}

/// What a resolution keeps of a workspace's settings: the user's trust in the repository, and the files and folders that
/// aren't known to be the user's own. Made by `crate::trust`; a session keeps its launch's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptGrants {
    /// Of the repository's committed file.
    pub repository: GrantFilter,
    others: Others,
    /// The repository's fnox files.
    pub fnox: Approval,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "owners", rename_all = "snake_case")]
enum Others {
    /// Nobody looked: no folder above and no local file grants anything.
    Unchecked,
    /// The project's local files and the folders above that aren't the user's own, by path; every other one is.
    Checked(BTreeMap<PathBuf, Owner>),
}

impl KeptGrants {
    /// Nothing: whose the files are, or what the user decided, can't be read.
    pub fn none() -> Self {
        Self {
            repository: GrantFilter::None,
            others: Others::Unchecked,
            fnox: Approval::Own,
        }
    }

    pub fn checked(repository: GrantFilter, others: BTreeMap<PathBuf, Owner>) -> Self {
        Self {
            repository,
            others: Others::Checked(others),
            fnox: Approval::Own,
        }
    }

    /// Whose the folder `folder` above the project is.
    pub fn folder(&self, folder: &Path) -> Owner {
        match &self.others {
            Others::Unchecked => Owner::Folder(GrantFilter::None),
            Others::Checked(owners) => owners.get(folder).cloned().unwrap_or(Owner::User),
        }
    }

    /// Whose the project's local file at `file` is.
    pub fn local(&self, file: &Path) -> Owner {
        match &self.others {
            Others::Unchecked => Owner::Repository(GrantFilter::None),
            Others::Checked(owners) => owners.get(file).cloned().unwrap_or(Owner::User),
        }
    }

    /// Whose `file`, of `level`'s `sharing`, is.
    pub fn owner(&self, level: &Level, file: &Path, sharing: Sharing) -> Owner {
        match (level.kind, sharing) {
            (LevelKind::Global, _) => Owner::User,
            (LevelKind::Parent, _) => self.folder(level.dir.parent().unwrap_or(&level.dir)),
            (LevelKind::Repository, Sharing::Shared) => Owner::Repository(self.repository.clone()),
            (LevelKind::Repository, Sharing::Local) => self.local(file),
        }
    }

    /// Takes the local file at `file` from the user's own: a session only ever keeps less.
    pub fn narrow(&mut self, file: PathBuf, owner: Owner) {
        match &mut self.others {
            Others::Unchecked => {}
            Others::Checked(owners) => match (owners.get(&file), &owner) {
                (None, Owner::Unverified | Owner::Folder(_) | Owner::Repository(_))
                | (Some(Owner::Unverified), Owner::Repository(_)) => {
                    owners.insert(file, owner);
                }
                (_, Owner::User)
                | (Some(Owner::User | Owner::Folder(_) | Owner::Repository(_)), _)
                | (Some(Owner::Unverified), Owner::Unverified | Owner::Folder(_)) => {}
            },
        }
    }
}

/// For tests of files whose owner isn't the point: everything but the committed file is the user's own.
#[cfg(test)]
impl From<GrantFilter> for KeptGrants {
    fn from(repository: GrantFilter) -> Self {
        Self::checked(repository, BTreeMap::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_one_stable_line() {
        assert_eq!(
            GrantEntry::entry("sandbox.filesystem", "~/.cargo", "write").as_str(),
            "sandbox.filesystem.\"~/.cargo\" = \"write\""
        );
        assert_eq!(
            GrantEntry::set("sandbox.allow_tcp_listening", true).as_str(),
            "sandbox.allow_tcp_listening = true"
        );
        assert_eq!(
            GrantEntry::item("tools.permissions.allow", "bash(git *)").as_str(),
            "tools.permissions.allow \"bash(git *)\""
        );
    }

    #[test]
    fn filters_keep_what_they_name() {
        let a = GrantEntry::item("sandbox.presets", "rust");
        let b = GrantEntry::item("sandbox.presets", "swift");
        assert!(GrantFilter::All.keeps(&a));
        assert!(!GrantFilter::None.keeps(&a));
        let only = GrantFilter::Only([a.clone()].into());
        assert!(only.keeps(&a));
        assert!(!only.keeps(&b));
        assert!(!GrantFilter::Only(Grants::new()).keeps(&a));
        let mut items = vec!["rust", "swift"];
        let mut left_out = Vec::new();
        only.retain(&mut items, |p| GrantEntry::item("sandbox.presets", *p), &mut left_out);
        assert_eq!(items, ["rust"]);
        assert_eq!(left_out, [b]);
    }

    #[test]
    fn a_session_only_ever_keeps_less() {
        let file = PathBuf::from("/r/.piton/config.local.toml");
        let gone = Owner::Repository(GrantFilter::None);
        let mut kept = KeptGrants::from(GrantFilter::All);
        kept.narrow(file.clone(), Owner::User);
        assert_eq!(kept.local(&file), Owner::User);
        kept.narrow(file.clone(), Owner::Unverified);
        kept.narrow(file.clone(), gone.clone());
        kept.narrow(file.clone(), Owner::User);
        kept.narrow(file.clone(), Owner::Repository(GrantFilter::All));
        assert_eq!(kept.local(&file), gone);
        assert_eq!(kept.folder(Path::new("/above")), Owner::User);
        assert_eq!(
            serde_json::from_str::<KeptGrants>(&serde_json::to_string(&kept).unwrap()).unwrap(),
            kept
        );
        let none = KeptGrants::none();
        assert_eq!(none.local(&file), gone);
        assert_eq!(none.folder(Path::new("/above")), Owner::Folder(GrantFilter::None));
        assert_eq!(
            serde_json::from_str::<KeptGrants>(&serde_json::to_string(&none).unwrap()).unwrap(),
            none
        );
    }

    #[test]
    fn filters_round_trip_as_json() {
        for filter in [
            GrantFilter::All,
            GrantFilter::None,
            GrantFilter::Only([GrantEntry::item("sandbox.presets", "rust")].into()),
        ] {
            let json = serde_json::to_string(&filter).unwrap();
            assert_eq!(serde_json::from_str::<GrantFilter>(&json).unwrap(), filter, "{json}");
        }
    }
}
