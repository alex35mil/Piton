//! The chats the apps list: the Assistant, every project's and parent's chat the state database has, a chat for every
//! favorite project (saved when the configuration names it, so a favorite is always listed) and for every project with
//! a session of the user's (saved with the session), and a chat for every Epic
//! and parent Task the relations record (saved when one is recorded, so an Epic in progress is listed before its chat's
//! first message). Each entry carries
//! the name the apps show, decided here ("Assistant", "kiddo's agent", a parent's title), its session's entry while it has
//! one, and when its conversation last moved. Sent with the session list on every change, so building it starts no program:
//! what Git and fnox have a say in is worked out in the background and kept ([`super::shown_defaults`], [`Favorites`]).

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;

use super::{
    super::{Caller, Daemon},
    parents::parent_kind,
};
use crate::{
    chat::{Chat, ChatId, ChatScope},
    project::identity::ProjectRef,
    relations::{ParentKind, ParentRecord},
    session::{
        self, SessionEntry,
        groups::{GroupHead, ParentChats},
        lock,
    },
};

/// One chat in the apps' list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatEntry {
    pub chat: ChatId,
    pub scope: ChatScope<ProjectRef>,
    /// When it was created, Unix milliseconds: a parent's group takes its place from it (`session::groups`), and the
    /// apps get it with the group.
    #[serde(skip)]
    pub created_at: u64,
    /// What the apps call it.
    pub name: String,
    /// A parent's chat's kind (Epic or parent Task): the project's relations', else the one kept with the chat since it
    /// was started or opened; none for the others, and for a parent neither has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentKind>,
    /// Its session's entry, while it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionEntry>,
    /// When its conversation last moved (its newest message, across its chain), Unix milliseconds; none before its
    /// first message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_at: Option<u64>,
    /// A project chat whose project is a favorite: the sidebar lists that project even with nothing running.
    pub favorite: bool,
    /// A parent's chat's gates: which wait for the user in the work it drives (the ones the user chose, else the
    /// configured defaults). None for the Assistant's and a project's chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gates: Option<crate::session::gates::Gates>,
    /// The models its sessions run with: its own or the configured default, and what that default is now.
    pub models: crate::chat::models::ChatModelsView,
}

/// The favorite projects, as the list marks them: which checkout a favorite is takes Git.
#[derive(Default)]
pub(in crate::daemon) struct Favorites {
    /// The favorites the configuration named when they were looked at, and whether each was a checkout.
    looked: Vec<(PathBuf, bool)>,
    sources: BTreeSet<PathBuf>,
}

/// The name the apps show for a chat of `scope`: "Assistant" for the app's; "‹project›'s agent" for a project's (a bare
/// apostrophe after a name ending in "s"; "agent" lowercase, so it reads with a lowercase project name); a parent's own
/// title.
pub fn chat_name(scope: &ChatScope) -> String {
    match scope {
        ChatScope::App => "Assistant".into(),
        ChatScope::Project { project: source } => {
            let project = project_name(source);
            match project.ends_with('s') || project.ends_with('S') {
                true => format!("{project}' agent"),
                false => format!("{project}'s agent"),
            }
        }
        ChatScope::Parent { item, .. } => item.title.clone(),
    }
}

fn project_name(source: &Path) -> String {
    source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.display().to_string())
}

/// When a chat's conversation last moved: its newest message across its chain.
fn message_at(chat: &Chat) -> Option<u64> {
    chat.chain.iter().filter_map(|link| link.last_message_at).max()
}

impl Daemon {
    /// Every chat the apps list, the app's first, then by name. A chat in History isn't listed. Built with every change of
    /// the list, so what several chats share (a project's parents and defaults) is read once, and no program is started.
    pub fn chat_entries(self: &Arc<Self>) -> Vec<ChatEntry> {
        let chats: Vec<Chat> = match lock(&self.state).chats() {
            Ok(chats) => chats
                .into_iter()
                .filter(|chat| match chat.place {
                    crate::chat::Place::Listed => true,
                    crate::chat::Place::InHistory { .. } => false,
                })
                .collect(),
            Err(e) => {
                crate::log!("chats: can't read them for the list: {e}");
                return Vec::new();
            }
        };
        let favorites = self.shown_favorites();
        let mut sessions: BTreeMap<session::SessionKey, SessionEntry> = self
            .entries_of(
                chats
                    .iter()
                    .filter_map(|chat| self.records.get(chat.session?))
                    .collect(),
            )
            .into_iter()
            .map(|entry| (entry.key, entry))
            .collect();
        let mut parents = BTreeMap::new();
        let mut defaults = BTreeMap::new();
        let mut entries: Vec<ChatEntry> = chats
            .into_iter()
            .filter_map(|chat| {
                let scope = chat.scope.shown(|source| self.project_ref(source))?;
                let defaults = defaults
                    .entry(chat.scope.source().map(Path::to_path_buf))
                    .or_insert_with(|| self.shown_defaults(&chat.scope));
                Some(ChatEntry {
                    scope,
                    name: chat_name(&chat.scope),
                    parent: match &chat.scope {
                        ChatScope::Parent { project: source, .. } => parent_kind(
                            &chat,
                            parents.entry(source.clone()).or_insert_with(|| self.parents(source)),
                        ),
                        ChatScope::App | ChatScope::Project { .. } => None,
                    },
                    session: chat.session.and_then(|key| sessions.remove(&key)),
                    message_at: message_at(&chat),
                    gates: defaults.gates(&chat),
                    models: defaults.models(&chat),
                    favorite: match &chat.scope {
                        ChatScope::Project { project: source } => favorites.contains(source),
                        ChatScope::App | ChatScope::Parent { .. } => false,
                    },
                    chat: chat.id,
                    created_at: chat.created_at,
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            let rank = |scope: &ChatScope<ProjectRef>| match scope {
                ChatScope::App => 0,
                ChatScope::Project { .. } | ChatScope::Parent { .. } => 1,
            };
            (rank(&a.scope), a.name.to_lowercase(), a.chat).cmp(&(rank(&b.scope), b.name.to_lowercase(), b.chat))
        });
        entries
    }

    /// The parents' chats, for the session list's groups.
    pub(in crate::daemon) fn parent_chats(entries: &[ChatEntry]) -> ParentChats {
        entries
            .iter()
            .filter_map(|entry| match &entry.scope {
                ChatScope::Parent { project, item } => Some((
                    (project.path.clone(), item.id.clone()),
                    GroupHead {
                        chat: entry.chat,
                        created_at: entry.created_at,
                    },
                )),
                ChatScope::App | ChatScope::Project { .. } => None,
            })
            .collect()
    }

    /// The favorites the configuration names, and whether each is a checkout now, by the file system alone.
    fn favorite_places(&self) -> Vec<(PathBuf, bool)> {
        let config = self.config();
        config
            .favorites
            .iter()
            .map(|f| crate::config::expand_home(f, &config.paths.home))
            .map(|path| {
                let there = path.join(".git").exists();
                (path, there)
            })
            .collect()
    }

    /// The favorites' source checkouts, for the list: as they were looked at last. When one came or went since (a volume
    /// that wasn't mounted), they're looked at again in the background, and the list is sent again.
    fn shown_favorites(self: &Arc<Self>) -> BTreeSet<PathBuf> {
        let places = self.favorite_places();
        let mut favorites = lock(&self.favorites);
        if favorites.looked != places {
            favorites.looked = places;
            let daemon = self.clone();
            tokio::task::spawn_blocking(move || {
                daemon.ensure_listed_chats();
                let _ = daemon.list_changed.send(());
            });
        }
        favorites
            .sources
            .iter()
            .filter(|source| source.join(".git").exists())
            .cloned()
            .collect()
    }

    /// Looks at the favorites, with Git: their source checkouts, kept for the list. One that isn't a checkout under the
    /// roots is left out.
    fn favorite_sources(&self) -> BTreeSet<PathBuf> {
        let looked = self.favorite_places();
        let sources: BTreeSet<PathBuf> = looked
            .iter()
            .filter_map(|(path, _)| self.found_place(path, Caller::Apps).ok())
            .map(|place| place.source().to_path_buf())
            .collect();
        *lock(&self.favorites) = Favorites {
            looked,
            sources: sources.clone(),
        };
        sources
    }

    /// Saves the Assistant, a chat for every favorite project and every project with a session of the user's that isn't
    /// archived, and a chat for every recorded Epic and parent Task, each that has none, so the list always has them;
    /// saving one starts no pi. Run at start, after the configuration changes, and after the relations change (each
    /// sends the list after). A failure is logged; the list shows what's saved.
    pub(in crate::daemon) fn ensure_listed_chats(&self) {
        let favorites = self
            .favorite_sources()
            .into_iter()
            .map(|source| ChatScope::Project { project: source });
        let worked_in: BTreeSet<PathBuf> = self
            .records
            .standalone()
            .into_iter()
            .filter(|record| match &record.placement {
                session::Placement::Source { .. }
                | session::Placement::Worker {
                    worker: session::WorkerPlacement::Active { .. } | session::WorkerPlacement::Pending { .. },
                } => true,
                session::Placement::Worker {
                    worker: session::WorkerPlacement::Archived { .. },
                } => false,
            })
            .map(|record| record.project)
            .collect();
        let parents = self.recorded_parent_scopes();
        let scopes: Vec<ChatScope> = std::iter::once(ChatScope::App)
            .chain(favorites)
            .chain(
                worked_in
                    .into_iter()
                    .map(|source| ChatScope::Project { project: source }),
            )
            .chain(parents)
            .collect();
        self.save_listed_chats(scopes);
    }

    /// Saves the chat of the project a new session of the user's runs in, when it has none, so the list has it; the
    /// caller sends the list after.
    pub(in crate::daemon) fn ensure_project_chat(&self, source: &Path) {
        self.save_listed_chats([ChatScope::Project {
            project: source.to_path_buf(),
        }]);
    }

    /// Saves each of `scopes`' chats that has none; saving one starts no pi. A failure is logged.
    fn save_listed_chats(&self, scopes: impl IntoIterator<Item = ChatScope>) {
        let now = session::now_ms();
        let state = lock(&self.state);
        for scope in scopes {
            match state.chat_known(&scope) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    crate::log!("chats: can't read {}: {e}", scope.key());
                    continue;
                }
            }
            if let Err(e) = state.chat_for(&scope, now) {
                crate::log!("chats: can't save {}: {e}", scope.key());
            }
        }
    }

    /// A chat scope for every Epic and parent Task the relations record as still going (not Done or Canceled), in every
    /// project. A finished one's chat is listed only if it was saved before (opened, or used).
    fn recorded_parent_scopes(&self) -> Vec<ChatScope> {
        let sources = match lock(&self.state).workflow_entity_sources() {
            Ok(sources) => sources,
            Err(e) => {
                crate::log!("chats: can't read the projects with workflow entities: {e}");
                return Vec::new();
            }
        };
        sources
            .into_iter()
            .flat_map(|source| {
                self.parents(&source)
                    .into_iter()
                    .filter(ParentRecord::open)
                    .map(move |parent| ChatScope::Parent {
                        project: source.clone(),
                        item: crate::relations::TrackerItem {
                            id: parent.item,
                            reference: parent.reference,
                            title: parent.title,
                            url: None,
                        },
                    })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(chat_name(&ChatScope::App), "Assistant");
        assert_eq!(
            chat_name(&ChatScope::Project {
                project: "/p/kiddo".into()
            }),
            "kiddo's agent"
        );
        assert_eq!(
            chat_name(&ChatScope::Project {
                project: "/p/Notes".into()
            }),
            "Notes' agent"
        );
        assert_eq!(
            chat_name(&ChatScope::Parent {
                project: "/p/kiddo".into(),
                item: crate::relations::TrackerItem {
                    id: "github:me/kiddo#92".parse().unwrap(),
                    reference: Some("#92".into()),
                    title: "Offline mode".into(),
                    url: None,
                },
            }),
            "Offline mode"
        );
    }

    #[test]
    fn the_last_message_is_the_newest_across_the_chain() {
        let link = |last: Option<u64>| crate::chat::ChainLink {
            file: "/f".into(),
            started_at: 0,
            reason: None,
            last_message_at: last,
            ended_at: None,
            indexed: false,
        };
        let chat = Chat {
            id: 1,
            scope: ChatScope::App,
            created_at: 0,
            session: None,
            chain: vec![link(Some(5)), link(Some(9)), link(None)],
            place: crate::chat::Place::Listed,
            parent_kind: None,
            gates: None,
            models: Default::default(),
        };
        assert_eq!(message_at(&chat), Some(9));
    }
}
