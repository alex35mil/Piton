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
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;

use super::{
    super::{Caller, Daemon},
    parents::parent_kind,
};
use crate::{
    chat::{Chat, ChatId, ChatSubject},
    project::identity::ProjectId,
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
    pub subject: ChatSubject,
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

/// The favorite projects, as the list marks them: which project a favorite folder has takes Git.
#[derive(Default)]
pub(in crate::daemon) struct Favorites {
    /// The favorites the configuration named when they were looked at, and what was there.
    looked: Vec<(PathBuf, GitFolder)>,
    /// Each with where its source is.
    projects: BTreeMap<ProjectId, PathBuf>,
}

/// Which repository is in a folder, as far as the file system says without reading it: its Git folder's volume and number, or
/// none. Another one put there has others.
type GitFolder = Option<(u64, u64)>;

fn git_folder(path: &Path) -> GitFolder {
    path.join(".git")
        .metadata()
        .ok()
        .map(|folder| (folder.dev(), folder.ino()))
}

/// The name the apps show for a chat about `subject`: "Assistant" for the app's; "‹project›'s agent" for a project's (a bare
/// apostrophe after a name ending in "s"; "agent" lowercase, so it reads with a lowercase project name); a parent's own
/// title.
pub fn chat_name(subject: &ChatSubject) -> String {
    match subject {
        ChatSubject::App => "Assistant".into(),
        // Nothing shows one yet.
        ChatSubject::Scope { scope } => format!("scope {}", scope.0),
        ChatSubject::Project { project } => {
            let project = &project.name;
            match project.ends_with('s') || project.ends_with('S') {
                true => format!("{project}' agent"),
                false => format!("{project}'s agent"),
            }
        }
        ChatSubject::Parent { item, .. } => item.title.clone(),
    }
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
            .map(|chat| {
                let defaults = defaults
                    .entry(chat.subject.project_id())
                    .or_insert_with(|| self.shown_defaults(&chat.subject));
                ChatEntry {
                    name: chat_name(&chat.subject),
                    parent: match &chat.subject {
                        ChatSubject::Parent { project, .. } => parent_kind(
                            &chat,
                            parents
                                .entry(project.path.clone())
                                .or_insert_with(|| self.parents(&project.path)),
                        ),
                        ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
                    },
                    session: chat.session.and_then(|key| sessions.remove(&key)),
                    message_at: message_at(&chat),
                    gates: defaults.gates(&chat),
                    models: defaults.models(&chat),
                    favorite: match &chat.subject {
                        ChatSubject::Project { project } => favorites.contains(&project.id),
                        ChatSubject::App | ChatSubject::Parent { .. } | ChatSubject::Scope { .. } => false,
                    },
                    chat: chat.id,
                    created_at: chat.created_at,
                    subject: chat.subject,
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            let rank = |subject: &ChatSubject| match subject {
                ChatSubject::App => 0,
                ChatSubject::Project { .. } | ChatSubject::Parent { .. } | ChatSubject::Scope { .. } => 1,
            };
            (rank(&a.subject), a.name.to_lowercase(), a.chat).cmp(&(rank(&b.subject), b.name.to_lowercase(), b.chat))
        });
        entries
    }

    /// The parents' chats, for the session list's groups.
    pub(in crate::daemon) fn parent_chats(entries: &[ChatEntry]) -> ParentChats {
        entries
            .iter()
            .filter_map(|entry| match &entry.subject {
                ChatSubject::Parent { project, item } => Some((
                    (project.id, item.id.clone()),
                    GroupHead {
                        chat: entry.chat,
                        created_at: entry.created_at,
                    },
                )),
                ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
            })
            .collect()
    }

    /// The favorites the configuration names, and what's there now, by the file system alone.
    fn favorite_places(&self) -> Vec<(PathBuf, GitFolder)> {
        let config = self.config();
        config
            .favorites
            .iter()
            .map(|f| crate::config::expand_home(f, &config.paths.home))
            .map(|path| {
                let there = git_folder(&path);
                (path, there)
            })
            .collect()
    }

    /// The favorite projects, for the list: as they were looked at last. When one came or went since (a volume
    /// that wasn't mounted, another repository in its folder), they're looked at again in the background, and the list is sent again.
    fn shown_favorites(self: &Arc<Self>) -> BTreeSet<ProjectId> {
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
            .projects
            .iter()
            .filter(|(_, source)| source.join(".git").exists())
            .map(|(project, _)| *project)
            .collect()
    }

    /// Looks at the favorites, with Git: the projects whose repositories are there, kept for the list. One that isn't a
    /// checkout under the roots is left out.
    fn favorite_projects(&self) -> Vec<ProjectId> {
        let looked = self.favorite_places();
        let projects: BTreeMap<ProjectId, PathBuf> = looked
            .iter()
            .filter_map(|(path, _)| self.found_place(path, Caller::Apps).ok())
            .filter_map(|place| Some((self.project_of(&place).ok()?.project?, place.source().to_path_buf())))
            .collect();
        let found = projects.keys().copied().collect();
        *lock(&self.favorites) = Favorites { looked, projects };
        found
    }

    /// Saves the Assistant, a chat for every favorite project and every project with a session of the user's that isn't
    /// archived, and a chat for every recorded Epic and parent Task, each that has none, so the list always has them;
    /// saving one starts no pi. Run at start, after the configuration changes, and after the relations change (each
    /// sends the list after). A failure is logged; the list shows what's saved.
    pub(in crate::daemon) fn ensure_listed_chats(&self) {
        let favorites = self.favorite_projects();
        let projects = self.session_projects();
        let worked_in: BTreeSet<ProjectId> = self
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
            .filter_map(|record| projects.get(&record.key).map(|project| project.id))
            .collect();
        let projects = favorites.into_iter().chain(worked_in);
        let subjects: Vec<ChatSubject<ProjectId>> = std::iter::once(ChatSubject::App)
            .chain(projects.map(|project| ChatSubject::Project { project }))
            .chain(self.recorded_parents())
            .collect();
        self.save_listed_chats(subjects);
    }

    /// Saves the chat of the project a new session of the user's runs in, when it has none, so the list has it; the
    /// caller sends the list after.
    pub(in crate::daemon) fn ensure_project_chat(&self, project: ProjectId) {
        self.save_listed_chats([ChatSubject::Project { project }]);
    }

    /// Saves the chat about each of `subjects` that has none; saving one starts no pi. A failure is logged.
    fn save_listed_chats(&self, subjects: impl IntoIterator<Item = ChatSubject<ProjectId>>) {
        let now = session::now_ms();
        let state = lock(&self.state);
        for subject in subjects {
            let saved = match state.chat_about(&subject) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => state.chat_for(&subject, now).map(drop),
                Err(e) => Err(e),
            };
            if let Err(e) = saved {
                crate::log!("chats: can't save the one about {subject:?}: {e}");
            }
        }
    }

    /// Every Epic and parent Task the relations record as still going (not Done or Canceled), in every project. A finished
    /// one's chat is listed only if it was saved before (opened, or used). The relations are a path's: where two projects'
    /// repositories were, they don't say whose a parent is, so its chat is saved once it's opened or started.
    fn recorded_parents(&self) -> Vec<ChatSubject<ProjectId>> {
        let sources = match lock(&self.state).workflow_entity_sources() {
            Ok(sources) => sources,
            Err(e) => {
                crate::log!("chats: can't read the projects with workflow entities: {e}");
                return Vec::new();
            }
        };
        sources
            .into_iter()
            .filter(|source| !self.ambiguous(source))
            .filter_map(|source| Some((self.project_ref(&source)?.id, source)))
            .flat_map(|(project, source)| {
                self.parents(&source)
                    .into_iter()
                    .filter(ParentRecord::open)
                    .map(move |parent| ChatSubject::Parent {
                        project,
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
    use crate::chat::tests::project;

    #[test]
    fn names() {
        assert_eq!(chat_name(&ChatSubject::App), "Assistant");
        assert_eq!(
            chat_name(&ChatSubject::Project {
                project: project(1, "/p/kiddo")
            }),
            "kiddo's agent"
        );
        assert_eq!(
            chat_name(&ChatSubject::Project {
                project: project(1, "/p/Notes")
            }),
            "Notes' agent"
        );
        assert_eq!(
            chat_name(&ChatSubject::Parent {
                project: project(1, "/p/kiddo"),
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
    fn a_folder_with_another_repository_is_seen() {
        let dir = tempfile::tempdir().unwrap();
        let [app, other, away] = ["app", "other", "away"].map(|name| dir.path().join(name));
        for path in [&app, &other] {
            std::fs::create_dir_all(path.join(".git")).unwrap();
        }
        let mine = git_folder(&app);
        std::fs::rename(&app, &away).unwrap();
        assert_eq!(git_folder(&app), None);
        std::fs::rename(&other, &app).unwrap();
        assert!(git_folder(&app).is_some_and(|theirs| Some(theirs) != mine));
        std::fs::rename(&app, &other).unwrap();
        std::fs::rename(&away, &app).unwrap();
        assert_eq!(git_folder(&app), mine);
    }

    #[test]
    fn the_last_message_is_the_newest_across_the_chain() {
        let link = |last: Option<u64>| crate::chat::ChainLink {
            place: 0,
            file: "/f".into(),
            started_at: 0,
            reason: None,
            last_message_at: last,
            ended_at: None,
            indexed: false,
        };
        let chat = Chat {
            id: 1,
            subject: ChatSubject::App,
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
