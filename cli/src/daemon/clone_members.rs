//! Who is in a worker's clone: its sessions, and the chat that runs there. Everything a deletion lists, stops, archives, and
//! shows goes by this, so it's one answer everywhere.
//!
//! It's read from the sessions' records and the state database, both held for the whole question ([`Daemon::members`]). Every
//! session, chat, and flag is saved under one of them, so whoever decides in there and saves there too decides about what is.
//!
//! **Lock order:** the deletions (`Daemon::deletions`), then the records, then the state. Whoever has one takes only later ones.
//! In here nothing looks at the disk, runs a program, waits, or takes one of them again: what the disk says is gathered before
//! ([`Running`], [`PlaceOf`]), and the accepting step asks again when something joined a worker since.

use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

use super::{
    Daemon, places,
    route::{Records, RouteError},
};
use crate::{
    chat::{Chat, ChatId, ChatSubject, Place},
    project::{
        deletion::{SeenPrompt, WorkerDeletion},
        identity::FolderId,
    },
    session::{Lifecycle, Owner, Record, SessionKey, SessionStatus, lock},
    state::{State, StateError},
};

/// What deleting a worker does to a chat that runs in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatFate {
    /// The worker is its item's: it moves to the project's History.
    History,
    /// The worker is nobody's: it stays listed, and goes on elsewhere.
    Stays,
}

/// A chat that runs in a worker.
pub(super) struct ChatThere {
    pub chat: Chat,
    /// The one it runs, or is about to: a chat names a new session only after that was saved.
    pub session: Option<SessionKey>,
    pub fate: ChatFate,
}

/// A session that runs or starts, and where that really is, as it was right before the question.
pub(super) struct Running {
    pub key: SessionKey,
    pub workspace: PathBuf,
    /// It does something: it starts, works, asks the user, or stops.
    pub busy: bool,
    /// pi's file it's on, as its pi last said.
    pub file: Option<PathBuf>,
}

/// The conversation `record`'s session is on: its pi's, which may be ahead of the record, or the record's.
pub(super) fn conversation(record: &Record, running: &[Running]) -> Option<PathBuf> {
    let live = running.iter().find(|one| one.key == record.key);
    live.and_then(|one| one.file.clone())
        .or_else(|| record.placement.file().cloned())
}

/// Whose place a deletion's worker path is, looked at before the question ([`WorkerDeletion::holds_worker`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaceOf {
    /// The deletion's: its worker is there, or nothing is.
    Deletion,
    /// Another folder's, put there by hand since.
    Another,
}

impl PlaceOf {
    /// Looks at the disk.
    pub fn look(deletion: &WorkerDeletion) -> Self {
        match deletion.holds_worker() {
            true => PlaceOf::Deletion,
            false => PlaceOf::Another,
        }
    }
}

pub(super) struct CloneMembers<'a> {
    records: &'a BTreeMap<SessionKey, Record>,
    pub state: &'a State,
}

impl Daemon {
    /// Every session that runs or starts. Looks at the disk: one that starts may be found through a link that its project was
    /// left by.
    pub(super) fn running(&self) -> Vec<Running> {
        let live: Vec<Running> = lock(&self.sessions)
            .values()
            .map(|handle| {
                let now = handle.snapshot();
                Running {
                    key: handle.key,
                    workspace: now.workspace,
                    busy: match now.status {
                        SessionStatus::Working | SessionStatus::NeedsInput | SessionStatus::Stopping => true,
                        SessionStatus::Idle => false,
                    },
                    file: now.file.map(PathBuf::from),
                }
            })
            .collect();
        let starting = self.records.all().into_iter().filter_map(|record| {
            let workspace = match record.placement.lifecycle() {
                Some(Lifecycle::Creating { .. }) => record.workspace()?,
                Some(Lifecycle::Live { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. }) | None => {
                    return None;
                }
            };
            Some(Running {
                key: record.key,
                workspace: places::worker_path(&workspace),
                busy: true,
                file: None,
            })
        });
        live.into_iter().chain(starting).collect()
    }

    /// Asks `question` with the sessions' records and the state held: nothing of what it reads changes meanwhile. It must not
    /// take either lock itself, nor wait.
    pub(super) fn members<T>(&self, question: impl FnOnce(&CloneMembers<'_>) -> T) -> T {
        held(&self.records, &self.state, question)
    }
}

fn held<T>(records: &Records, state: &Mutex<State>, question: impl FnOnce(&CloneMembers<'_>) -> T) -> T {
    records.read(|records| {
        let state = lock(state);
        question(&CloneMembers { records, state: &state })
    })
}

impl CloneMembers<'_> {
    /// The sessions whose folder is the clone `folder`, archived ones too.
    fn in_folder(&self, folder: FolderId) -> Result<impl Iterator<Item = &Record>, StateError> {
        let keys = self.state.sessions_in_folder(folder)?;
        Ok(keys.into_iter().filter_map(|key| self.records.get(&key)))
    }

    /// The user's own sessions there: not a chat's, and none that's archived. One that only has the worker's name, from a
    /// clone that was removed without Piton, isn't there.
    pub fn own(&self, folder: FolderId) -> Result<Vec<Record>, StateError> {
        let own = self.in_folder(folder)?.filter(|record| match record.owner {
            Owner::Standalone => active(record),
            Owner::Chat { .. } => false,
        });
        Ok(own.cloned().collect())
    }

    /// The sessions a deletion is about, in their order: whose folder is its clone. While the place is the deletion's, also
    /// the one that runs the worker's parent's chat there: the chat goes with its item's worker.
    pub fn of(&self, deletion: &WorkerDeletion, place: PlaceOf) -> Result<Vec<SessionKey>, StateError> {
        let mut keys = self.state.sessions_in_folder(deletion.folder)?;
        match place {
            PlaceOf::Deletion => {
                let chat = self.parent_chat(deletion.folder, deletion.item.as_deref())?;
                let session = chat.and_then(|chat| self.records.get(&chat.session?));
                let there =
                    |r: &&Record| r.project == deletion.source && r.placement.worker_name() == Some(&deletion.name);
                keys.extend(session.filter(there).map(|record| record.key));
            }
            PlaceOf::Another => {}
        }
        keys.sort_unstable();
        keys.dedup();
        Ok(keys)
    }

    /// Those of [`CloneMembers::of`] that aren't archived.
    pub fn active(&self, deletion: &WorkerDeletion, place: PlaceOf) -> Result<Vec<Record>, StateError> {
        let records = self
            .of(deletion, place)?
            .into_iter()
            .filter_map(|key| self.records.get(&key));
        Ok(records.filter(|record| active(record)).cloned().collect())
    }

    /// The listed chat of the parent that `item` is, which runs in the worker made for it: the clone `folder`, whose project's
    /// it is.
    pub fn parent_chat(&self, folder: FolderId, item: Option<&str>) -> Result<Option<Chat>, StateError> {
        let Some(item) = item.and_then(crate::relations::TrackerItemId::parse) else {
            return Ok(None);
        };
        let of = self.state.folders_project(folder)?;
        let chats = self.state.chats()?;
        Ok(chats.into_iter().find(|chat| match (&chat.subject, chat.place) {
            (ChatSubject::Parent { project, item: its }, Place::Listed) => project.id == of && its.id == item,
            (ChatSubject::Parent { .. }, Place::InHistory { .. })
            | (ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. }, _) => false,
        }))
    }

    /// The chat that runs in the clone `folder`, with its session: the one of the parent the worker is for, or, for a clone
    /// Piton has no record of, whichever has a session there. Any other chat's session there is an error: a confirmation has no
    /// place for it, so nobody would be told.
    pub fn chat(&self, item: Option<&str>, folder: FolderId) -> Result<Option<ChatThere>, RouteError> {
        // By the sessions' owner: a chat names its new session only after that was saved.
        let there: Vec<(ChatId, SessionKey)> = self
            .in_folder(folder)?
            .filter(|record| active(record))
            .filter_map(|record| match record.owner {
                Owner::Chat { chat } => Some((chat, record.key)),
                Owner::Standalone => None,
            })
            .collect();
        let chat = match (self.parent_chat(folder, item)?, there.first()) {
            (Some(chat), _) => Some((chat, ChatFate::History)),
            (None, Some((id, _))) => {
                let chat = self.state.chats()?.into_iter().find(|chat| chat.id == *id);
                chat.map(|chat| (chat, ChatFate::Stays))
            }
            (None, None) => None,
        };
        let session = chat.as_ref().and_then(|(chat, _)| {
            let own = there.iter().find(|(id, _)| *id == chat.id);
            own.map(|(_, key)| *key).or(chat.session)
        });
        match there.iter().find(|(_, key)| Some(*key) != session) {
            None => Ok(chat.map(|(chat, fate)| ChatThere { chat, session, fate })),
            Some((_, key)) => Err(RouteError::State {
                message: format!(
                    "session {key} runs in this worker for another chat, so Piton can't show what its deletion takes. Remove \
                     the worker's folder yourself"
                ),
            }),
        }
    }

    /// The user's own sessions there with text or images in their box that weren't sent: a first prompt, or a later one.
    pub fn unsent(&self, folder: FolderId) -> Result<Vec<SeenPrompt>, StateError> {
        let drafts = self.state.drafts()?;
        let prompt = |record: Record| {
            let draft = drafts.iter().find(|d| d.target.session() == Some(record.key))?;
            (!draft.is_empty()).then(|| SeenPrompt::of(record.key, draft))
        };
        Ok(self.own(folder)?.into_iter().filter_map(prompt).collect())
    }

    /// Those of `records` the user flagged.
    pub fn flagged(&self, records: &[Record]) -> Result<Vec<SessionKey>, StateError> {
        let flags = self.state.flags()?;
        let keys = records.iter().map(|record| record.key);
        Ok(keys.filter(|key| flags.contains_key(key)).collect())
    }

    /// A session that runs, or starts, in `deletion`'s worker and isn't one of its own, such as one of a clone that was
    /// removed by hand.
    pub fn stranger(&self, deletion: &WorkerDeletion, running: &[Running]) -> Result<Option<SessionKey>, StateError> {
        let own = self.of(deletion, PlaceOf::Deletion)?;
        let there = running.iter().filter(|one| one.workspace.starts_with(&deletion.worker));
        Ok(there.map(|one| one.key).find(|key| !own.contains(key)))
    }
}

/// Whether a session has a folder to run in: not one that's archived, or waits for its worker.
fn active(record: &Record) -> bool {
    record.workspace().is_some()
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;
    use crate::{
        launch::SessionRuntime,
        session::{
            Placement,
            flag::{FlagKey, KeptFlag, Note},
        },
    };

    /// A stopped session in a project's source.
    fn stopped(key: SessionKey) -> Record {
        let file = PathBuf::from("/s/one.jsonl");
        Record {
            key,
            owner: Owner::Standalone,
            project: "/p/app".into(),
            runtime: SessionRuntime::Host,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: None,
            item: None,
            placement: Placement::Source {
                lifecycle: Lifecycle::Stopped { file },
            },
            created_at: 1,
            updated_at: 1,
            message_at: None,
            model: None,
        }
    }

    /// The user flags a session after the question looked at the flags, and before it ends: the flag waits, so whatever the
    /// question saves was decided by what is.
    #[test]
    fn no_flag_is_set_in_the_middle_of_a_question() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let record = stopped(7);
        let from = state
            .source_found(&crate::project::repository::Repository::imagined(&record.project, 7))
            .unwrap();
        state.create_session(&record, None, from).unwrap();
        let state = Mutex::new(state);
        let records = Records::default();
        let (looked, flag_it) = mpsc::channel::<()>();
        let (trying, tries) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let flagging = scope.spawn({
                let state = &state;
                move || {
                    flag_it.recv().unwrap();
                    trying.send(()).unwrap();
                    let flag = KeptFlag {
                        kind: serde_json::from_str::<FlagKey>("\"on_hold\"").unwrap(),
                        note: Note::of("").unwrap(),
                    };
                    assert!(lock(state).put_flag(7, &flag, 1).unwrap());
                }
            });
            held(&records, &state, |members| {
                assert!(members.state.flags().unwrap().is_empty());
                looked.send(()).unwrap();
                tries.recv().unwrap();
                std::thread::sleep(Duration::from_millis(50));
                assert!(members.state.flags().unwrap().is_empty());
            });
            flagging.join().unwrap();
        });
        assert!(lock(&state).flags().unwrap().contains_key(&7), "it's set right after");
    }
}
