//! The session list's groups: an Epic's or parent Task's sessions under that parent, headed by the parent's chat when
//! it has one. The daemon decides them from the work relations (`State::parents`) and the chats, and sends them with
//! the list; the apps draw what it sends. A parent whose chat was started before its agent recorded it is one from its
//! chat alone ([`with_started`]), so its group is there from the start and stays when its worker or launch fails.
//!
//! Groups are a tree that mirrors the work: an Epic's group holds its Tasks' sessions, and a parent Task under it is a
//! group of its own nested in the Epic's. Subtasks are leaves, so the tree is at most two levels deep, but the model
//! doesn't depend on it.
//!
//! - Every session appears once, as a child of its nearest parent. A session for the parent's own item (an Epic's
//!   `/epic` session from before chats) is an ordinary child of the parent's group, before its children's. A session
//!   with no item that the parent's chat started is the parent's too.
//! - A group's head is the parent's chat when it has one; else the apps draw a header from the parent's kind,
//!   reference, and title.
//! - A group's creation time is its place in the apps' list: its parent's chat's, so children starting and going away
//!   never move it. Without a chat it's its oldest session's, nested groups' included.
//! - A group exists when it holds a session (its own or a nested group's) or its parent has a chat.
//! - Groups never cross projects, by their numbers.
//! - A thread (a session at the source, `SessionKind::Thread`) is in no parent's group: the apps list it under its
//!   project's chat.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{SessionEntry, SessionKey};
use crate::{
    chat::ChatId,
    project::identity::ProjectId,
    relations::{ParentKind, ParentRecord, TrackerItem, TrackerItemId},
};

/// The parents' chats, by project and the parent's item.
pub type ParentChats = BTreeMap<(ProjectId, TrackerItemId), GroupHead>;

/// A parent's chat as its group's head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupHead {
    pub chat: ChatId,
    /// Unix milliseconds.
    pub created_at: u64,
}

/// One group of the session list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionGroup {
    pub parent: GroupParent,
    /// The parent's chat, drawn as the group's head; absent when the parent has none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatId>,
    /// Unix milliseconds: its chat's creation, else its oldest session's (nested groups' included), else, holding only
    /// nested chats, the oldest of those.
    pub created_at: u64,
    /// What it holds: its children's sessions, and its child parents' groups (a parent Task under an Epic).
    pub children: Vec<GroupChild>,
}

/// One thing a group holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupChild {
    Session { session: SessionKey },
    Group { group: Box<SessionGroup> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupParent {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub kind: ParentKind,
}

/// A project's parents: those the relations record, then each of `started` (its parents' chats' items, with their kinds)
/// they don't record yet, with no children: only a record says which those are.
pub fn with_started<'a>(
    mut recorded: Vec<ParentRecord>,
    started: impl Iterator<Item = (&'a TrackerItem, ParentKind)>,
) -> Vec<ParentRecord> {
    for (item, kind) in started {
        if recorded.iter().any(|parent| parent.item == item.id) {
            continue;
        }
        recorded.push(ParentRecord {
            item: item.id.clone(),
            reference: item.reference.clone(),
            title: item.title.clone(),
            kind,
            children: Vec::new(),
            status: None,
        });
    }
    recorded
}

/// The top-level groups of `sessions`, from each project's parents (`parents`) and their chats.
pub fn groups(
    sessions: &[SessionEntry],
    parents: &BTreeMap<ProjectId, Vec<ParentRecord>>,
    chats: &ParentChats,
) -> Vec<SessionGroup> {
    let mut groups = Vec::new();
    for (project, records) in parents {
        let mut here: Vec<&SessionEntry> = sessions
            .iter()
            .filter(|s| s.project.as_ref().is_some_and(|p| &p.id == project))
            .filter(|s| match s.kind {
                super::SessionKind::Session | super::SessionKind::Chat => true,
                super::SessionKind::Thread => false,
            })
            .collect();
        here.sort_by_key(|s| s.key);
        let tree = Tree {
            project: *project,
            records,
            sessions: &here,
            chats,
        };
        // The top: parents that no other parent lists as a child.
        for parent in records.iter().filter(|p| tree.parent_of(&p.item).is_none()) {
            if let Some(group) = tree.group(parent) {
                groups.push(group);
            }
        }
    }
    groups
}

/// One project's parents, sessions, and parents' chats.
struct Tree<'a> {
    project: ProjectId,
    records: &'a [ParentRecord],
    sessions: &'a [&'a SessionEntry],
    chats: &'a ParentChats,
}

impl Tree<'_> {
    /// The nearest parent listing `item` as a child: a parent Task over its Epic.
    fn parent_of(&self, item: &TrackerItemId) -> Option<&ParentRecord> {
        self.records
            .iter()
            .filter(|p| &p.item != item)
            .filter(|p| p.children.contains(item))
            .min_by_key(|p| match p.kind {
                ParentKind::Task => 0,
                ParentKind::Epic => 1,
            })
    }

    /// The record of the parent that is `item`, when it's one.
    fn record_of(&self, item: &TrackerItemId) -> Option<&ParentRecord> {
        self.records.iter().find(|p| &p.item == item)
    }

    /// `parent`'s chat, when it has one.
    fn head_of(&self, parent: &ParentRecord) -> Option<GroupHead> {
        self.chats.get(&(self.project, parent.item.clone())).copied()
    }

    /// `parent`'s group, or `None` when it holds no session and has no chat.
    fn group(&self, parent: &ParentRecord) -> Option<SessionGroup> {
        let item_of = |s: &SessionEntry| s.item.as_ref().map(|item| item.id.clone());
        // The parent's own sessions first, then its children's that aren't parents themselves, in session order.
        let own = self
            .sessions
            .iter()
            .filter(|s| item_of(s).as_ref() == Some(&parent.item));
        let head = self.head_of(parent);
        let chat = head.map(|head| head.chat);
        let children_sessions = self.sessions.iter().filter(|s| match item_of(s) {
            Some(item) => {
                item != parent.item
                    && self.record_of(&item).is_none()
                    && self.parent_of(&item).is_some_and(|nearest| nearest.item == parent.item)
            }
            // Work with no item that the parent's chat started is the parent's.
            None => match s.started_by {
                super::StartedBy::Chat { chat: by } => chat == Some(by),
                super::StartedBy::User | super::StartedBy::Session { .. } => false,
            },
        });
        let mut children: Vec<GroupChild> = own
            .chain(children_sessions)
            .map(|s| GroupChild::Session { session: s.key })
            .collect();
        // The child parents: each its own group, nested here, in record order.
        for child_parent in self.records.iter().filter(|p| {
            self.parent_of(&p.item)
                .is_some_and(|nearest| nearest.item == parent.item)
        }) {
            if let Some(group) = self.group(child_parent) {
                children.push(GroupChild::Group { group: Box::new(group) });
            }
        }
        // Neither a chat nor a child: no group.
        let created_at = head
            .map(|head| head.created_at)
            .or_else(|| self.oldest_session(&children))
            .or_else(|| oldest_nested(&children))?;
        Some(SessionGroup {
            parent: GroupParent {
                id: parent.item.to_string(),
                reference: parent.reference.clone(),
                title: parent.title.clone(),
                kind: parent.kind,
            },
            chat,
            created_at,
            children,
        })
    }

    /// When the oldest session of `children` was created, nested groups' included.
    fn oldest_session(&self, children: &[GroupChild]) -> Option<u64> {
        children
            .iter()
            .filter_map(|child| match child {
                GroupChild::Session { session } => {
                    self.sessions.iter().find(|s| s.key == *session).map(|s| s.created_at)
                }
                GroupChild::Group { group } => self.oldest_session(&group.children),
            })
            .min()
    }
}

/// When the oldest group directly in `children` was created.
fn oldest_nested(children: &[GroupChild]) -> Option<u64> {
    children
        .iter()
        .filter_map(|child| match child {
            GroupChild::Session { .. } => None,
            GroupChild::Group { group } => Some(group.created_at),
        })
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        Lifecycle, Placement, Record, StartedBy,
        lifecycle::{Run, Step},
    };

    fn session(key: SessionKey, project: &str, item: Option<&str>) -> SessionEntry {
        let record = Record {
            key,
            owner: Default::default(),
            project: project.into(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: None,
            item: item.map(|id| TrackerItem {
                id: id.parse().unwrap(),
                reference: None,
                title: "t".into(),
                url: None,
            }),
            // In a worker: a session (at the source it's a thread, which no parent groups).
            placement: Placement::Worker {
                worker: crate::session::WorkerPlacement::Active {
                    name: format!("w{key}"),
                    lifecycle: Lifecycle::Creating {
                        run: Run::first(Default::default()),
                        step: Step::Launch,
                    },
                },
            },
            created_at: 100 + key,
            updated_at: 0,
            message_at: None,
            model: None,
        };
        SessionEntry {
            project: Some(crate::project::identity::ProjectRef {
                // One number for each path.
                id: id_of(project),
                name: project.rsplit('/').next().unwrap().into(),
                path: project.into(),
            }),
            ..SessionEntry::of(&record, None, None, None).unwrap()
        }
    }

    fn parent(id: &str, kind: ParentKind, children: &[&str]) -> ParentRecord {
        ParentRecord {
            item: id.parse().unwrap(),
            reference: Some(format!("#{}", id.rsplit('#').next().unwrap())),
            title: format!("parent {id}"),
            kind,
            children: children.iter().map(|c| c.parse().unwrap()).collect(),
            status: None,
        }
    }

    fn id_of(project: &str) -> ProjectId {
        ProjectId(match project {
            "/p/app" => 1,
            _ => 2,
        })
    }

    fn app(records: Vec<ParentRecord>) -> BTreeMap<ProjectId, Vec<ParentRecord>> {
        BTreeMap::from([(id_of("/p/app"), records)])
    }

    fn head(chat: ChatId, created_at: u64) -> GroupHead {
        GroupHead { chat, created_at }
    }

    fn no_chats() -> ParentChats {
        ParentChats::new()
    }

    /// Every session key in a group, nested ones included, in order.
    fn keys(group: &SessionGroup) -> Vec<SessionKey> {
        let mut out = Vec::new();
        for child in &group.children {
            match child {
                GroupChild::Session { session } => out.push(*session),
                GroupChild::Group { group } => out.extend(keys(group)),
            }
        }
        out
    }

    /// Epic #10 with Tasks #11 and #12, and #20, a parent Task with subtask #21 (the Epic's records list it as a
    /// planned Task too). The parent Task's group nests in the Epic's; each parent's own sessions are its group's first
    /// children; every session appears once. Another project's sessions and a session with no item stay out; #30 has
    /// no session and no chat.
    #[test]
    fn a_parent_task_nests_in_its_epic_and_every_session_appears_once() {
        let sessions = [
            session(1, "/p/app", Some("github:me/app#10")),
            session(2, "/p/app", Some("github:me/app#11")),
            session(3, "/p/app", Some("github:ME/App#12")),
            session(4, "/p/app", Some("github:me/app#20")),
            session(5, "/p/app", Some("github:me/app#21")),
            session(6, "/p/app", None),
            session(7, "/p/other", Some("github:me/app#11")),
            session(8, "/p/app", Some("github:me/app#10")),
        ];
        let groups = groups(
            &sessions,
            &app(vec![
                parent(
                    "github:me/app#10",
                    ParentKind::Epic,
                    &[
                        "github:me/app#11",
                        "github:me/app#12",
                        "github:me/app#20",
                        "github:me/app#21",
                    ],
                ),
                parent("github:me/app#20", ParentKind::Task, &["github:me/app#21"]),
                parent("github:me/app#30", ParentKind::Epic, &["github:me/app#31"]),
            ]),
            &no_chats(),
        );
        assert_eq!(
            groups.len(),
            1,
            "one top-level group: the parent Task is inside the Epic; #30 holds nothing"
        );
        let epic = &groups[0];
        assert_eq!(epic.chat, None);
        assert_eq!(epic.created_at, 101, "no chat: its oldest session's");
        assert_eq!(
            epic.children,
            [
                GroupChild::Session { session: 1 },
                GroupChild::Session { session: 8 },
                GroupChild::Session { session: 2 },
                GroupChild::Session { session: 3 },
                GroupChild::Group {
                    group: Box::new(SessionGroup {
                        parent: GroupParent {
                            id: "github:me/app#20".into(),
                            reference: Some("#20".into()),
                            title: "parent github:me/app#20".into(),
                            kind: ParentKind::Task,
                        },
                        chat: None,
                        created_at: 104,
                        children: vec![GroupChild::Session { session: 4 }, GroupChild::Session { session: 5 }],
                    })
                },
            ]
        );
        let mut all = keys(epic);
        all.sort();
        assert_eq!(all, [1, 2, 3, 4, 5, 8], "each once");
    }

    /// A parent's chat heads its group, and makes the group even with no session in it.
    #[test]
    fn a_parents_chat_heads_its_group() {
        let records = app(vec![
            parent("github:me/app#10", ParentKind::Epic, &["github:me/app#11"]),
            parent("github:me/app#30", ParentKind::Epic, &["github:me/app#31"]),
        ]);
        let chats = ParentChats::from([
            ((id_of("/p/app"), "github:me/app#10".parse().unwrap()), head(7, 50)),
            ((id_of("/p/app"), "github:me/app#30".parse().unwrap()), head(9, 60)),
        ]);
        let groups = groups(&[session(2, "/p/app", Some("github:me/app#11"))], &records, &chats);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].chat, Some(7));
        assert_eq!(groups[0].children, [GroupChild::Session { session: 2 }]);
        assert_eq!(groups[1].chat, Some(9), "a chat alone makes the group");
        assert!(groups[1].children.is_empty());
        assert_eq!(groups[1].created_at, 60);
    }

    /// Two projects that had one folder: the records are the folder's, and each has only its own sessions and chat under them.
    #[test]
    fn two_projects_at_one_path_have_their_own_groups() {
        let epic = || parent("github:me/app#10", ParentKind::Epic, &["github:me/app#11"]);
        let mut theirs = session(3, "/p/app", Some("github:me/app#11"));
        theirs.project.as_mut().unwrap().id = ProjectId(5);
        let sessions = [session(2, "/p/app", Some("github:me/app#11")), theirs];
        let records = BTreeMap::from([(id_of("/p/app"), vec![epic()]), (ProjectId(5), vec![epic()])]);
        let item = || "github:me/app#10".parse().unwrap();
        let chats = ParentChats::from([
            ((ProjectId(5), item()), head(8, 60)),
            ((id_of("/p/app"), item()), head(7, 50)),
        ]);
        let groups: Vec<_> = groups(&sessions, &records, &chats)
            .iter()
            .map(|group| (group.chat, keys(group)))
            .collect();
        assert_eq!(groups, [(Some(7), vec![2]), (Some(8), vec![3])]);
    }

    /// An Epic started before the relations record it has its group from its chat, and the same one, in the same place,
    /// once they do: then with its Tasks.
    #[test]
    fn a_started_parent_has_its_group_before_its_record() {
        let item = TrackerItem {
            id: "github:me/app#10".parse().unwrap(),
            reference: Some("#10".into()),
            title: "parent github:me/app#10".into(),
            url: None,
        };
        let chats = ParentChats::from([((id_of("/p/app"), item.id.clone()), head(7, 50))]);
        let sessions = [
            session(1, "/p/app", Some("github:me/app#10")),
            session(2, "/p/app", Some("github:me/app#11")),
        ];
        let listed = |recorded| {
            let parents = with_started(recorded, [(&item, ParentKind::Epic)].into_iter());
            let mut groups = groups(&sessions, &app(parents), &chats);
            assert_eq!(groups.len(), 1);
            groups.remove(0)
        };
        let started = listed(Vec::new());
        assert_eq!((started.chat, started.created_at), (Some(7), 50));
        assert_eq!(started.parent.kind, ParentKind::Epic);
        assert_eq!(started.children, [GroupChild::Session { session: 1 }]);
        let recorded = listed(vec![parent(
            "github:me/app#10",
            ParentKind::Epic,
            &["github:me/app#11"],
        )]);
        assert_eq!(recorded.parent, started.parent);
        assert_eq!((recorded.chat, recorded.created_at), (Some(7), 50));
        assert_eq!(keys(&recorded), [1, 2]);
    }

    /// A group's creation time is its chat's, whatever sessions its children start or lose; without a chat it's the
    /// oldest session's, a nested group's included.
    #[test]
    fn a_group_is_as_old_as_its_chat_else_as_its_oldest_session() {
        let records = app(vec![
            parent(
                "github:me/app#10",
                ParentKind::Epic,
                &["github:me/app#11", "github:me/app#20"],
            ),
            parent("github:me/app#20", ParentKind::Task, &["github:me/app#21"]),
        ]);
        let first = session(2, "/p/app", Some("github:me/app#21"));
        let second = session(3, "/p/app", Some("github:me/app#11"));
        let created = |sessions: &[SessionEntry], chats: &ParentChats| groups(sessions, &records, chats)[0].created_at;
        // Newer than its sessions, as a chat created after them is: still the chat's.
        let chats = ParentChats::from([((id_of("/p/app"), "github:me/app#10".parse().unwrap()), head(7, 500))]);
        for sessions in [vec![], vec![first.clone()], vec![first.clone(), second.clone()]] {
            assert_eq!(created(&sessions, &chats), 500, "{} sessions", sessions.len());
        }
        let both = [second.clone(), first];
        assert_eq!(created(&both, &no_chats()), 102, "the nested Task's is the oldest");
        assert_eq!(created(&[second], &no_chats()), 103);
        // Only the nested Task has a chat: the Epic still goes by its oldest session, and by that chat with none.
        let nested = ParentChats::from([((id_of("/p/app"), "github:me/app#20".parse().unwrap()), head(8, 500))]);
        assert_eq!(created(&both, &nested), 102);
        assert_eq!(created(&[], &nested), 500);
    }

    /// A thread is listed under its project's chat, never in a parent's group, even with a parent's item.
    #[test]
    fn threads_are_in_no_parent_s_group() {
        let records = app(vec![parent(
            "github:me/app#10",
            ParentKind::Epic,
            &["github:me/app#11"],
        )]);
        let thread = SessionEntry {
            kind: crate::session::SessionKind::Thread,
            ..session(3, "/p/app", Some("github:me/app#11"))
        };
        let groups = groups(
            &[thread, session(2, "/p/app", Some("github:me/app#11"))],
            &records,
            &ParentChats::new(),
        );
        assert_eq!(groups[0].children, [GroupChild::Session { session: 2 }]);
    }

    /// Work with no item that a parent's chat started belongs to the parent's group; another chat's, or the user's, doesn't.
    #[test]
    fn a_parent_chat_s_itemless_starts_join_its_group() {
        let records = app(vec![parent("github:me/app#10", ParentKind::Epic, &[])]);
        let chats = ParentChats::from([((id_of("/p/app"), "github:me/app#10".parse().unwrap()), head(7, 50))]);
        let started = |key, chat| SessionEntry {
            started_by: StartedBy::Chat { chat },
            ..session(key, "/p/app", None)
        };
        let sessions = [started(3, 7), started(4, 8), session(5, "/p/app", None)];
        let groups = groups(&sessions, &records, &chats);
        assert_eq!(groups[0].children, [GroupChild::Session { session: 3 }]);
    }

    /// A parent Task under an Epic nests as its own group whether it holds only its own session or only a subtask's.
    #[test]
    fn a_parent_task_without_children_or_own_session() {
        let records = || {
            app(vec![
                parent(
                    "github:me/app#10",
                    ParentKind::Epic,
                    &["github:me/app#20", "github:me/app#11"],
                ),
                parent("github:me/app#20", ParentKind::Task, &["github:me/app#21"]),
            ])
        };
        let only_task = groups(
            &[
                session(4, "/p/app", Some("github:me/app#20")),
                session(2, "/p/app", Some("github:me/app#11")),
            ],
            &records(),
            &no_chats(),
        );
        assert_eq!(only_task.len(), 1);
        match &only_task[0].children[..] {
            [GroupChild::Session { session: 2 }, GroupChild::Group { group }] => {
                assert_eq!(group.children, [GroupChild::Session { session: 4 }]);
            }
            other => panic!("expected #11's session, then the parent Task's group, got {other:?}"),
        }
        let only_subtask = groups(
            &[session(5, "/p/app", Some("github:me/app#21"))],
            &records(),
            &no_chats(),
        );
        match &only_subtask[0].children[..] {
            [GroupChild::Group { group }] => {
                assert_eq!(group.chat, None);
                assert_eq!(group.children, [GroupChild::Session { session: 5 }]);
            }
            other => panic!("expected the parent Task's group, got {other:?}"),
        }
    }

    #[test]
    fn the_wire_shape() {
        let groups = groups(
            &[session(2, "/p/app", Some("github:me/app#11"))],
            &app(vec![parent(
                "github:me/app#10",
                ParentKind::Epic,
                &["github:me/app#11"],
            )]),
            &ParentChats::from([((id_of("/p/app"), "github:me/app#10".parse().unwrap()), head(7, 50))]),
        );
        assert_eq!(
            serde_json::to_value(&groups[0]).unwrap(),
            serde_json::json!({"parent": {"id": "github:me/app#10", "reference": "#10",
                "title": "parent github:me/app#10", "kind": "epic"}, "chat": 7, "created_at": 50,
                "children": [{"kind": "session", "session": 2}]})
        );
    }
}
