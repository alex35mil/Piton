//! Removing the scratch files of finished work, which the user asks for in an app: whether it may be now, and doing it
//! (`work_files::scratch`). No agent can ask: a request of theirs never names an attempt by its number on the host.
//!
//! **Lock order:** `WorkFiles::scratch`, then the sessions' records or the state's, each alone. No file is touched with one of
//! these two.

use super::{Daemon, WorkFilesError};
use crate::{
    chat::{Chat, ChatSubject},
    project::place::CheckoutPlace,
    relations::{RelationError, TrackerItemId},
    session::{Owner, Record, lock},
    state::{State, StateError},
    work::{AttemptId, ItemError, ItemNumber, ItemState},
    work_files::{FolderRefusal, Limits, Scratch, ScratchRefusal, WorkFolder},
};

/// Why scratch files aren't removed, or not offered. The message is for the user.
#[derive(Debug, thiserror::Error)]
pub enum ScratchError {
    #[error("{item} isn't finished, so its scratch files stay")]
    NotFinished { item: ItemNumber },
    #[error("the session {session} still runs for {item}: stop it first")]
    Worked { item: ItemNumber, session: String },
    #[error(transparent)]
    Files(#[from] WorkFilesError),
    #[error(transparent)]
    Item(#[from] ItemError),
    #[error(transparent)]
    Relations(#[from] RelationError),
    #[error(transparent)]
    Folder(#[from] FolderRefusal),
    #[error(transparent)]
    Scratch(#[from] ScratchRefusal),
}

impl From<StateError> for ScratchError {
    fn from(error: StateError) -> Self {
        ScratchError::Files(error.into())
    }
}

impl Daemon {
    /// What there is to remove of the attempt's scratch files. None without any. Reads the whole folder: call it from a blocking
    /// task.
    pub fn removable_scratch(&self, attempt: AttemptId) -> Result<Option<Scratch>, ScratchError> {
        let _one = lock(&self.work_files.scratch);
        self.check_finished(attempt)?;
        match self.scratch_folder(attempt)? {
            Some((_, folder)) => Ok(folder.scratch()?),
            None => Ok(None),
        }
    }

    /// Removes them, when they're what the user `seen`. Done already is fine. Takes as long as there are files: call it from a
    /// blocking task.
    pub fn remove_scratch(&self, attempt: AttemptId, seen: &Scratch) -> Result<(), ScratchError> {
        let _one = lock(&self.work_files.scratch);
        self.check_finished(attempt)?;
        let Some((site, folder)) = self.scratch_folder(attempt)? else {
            return Ok(());
        };
        let removed = remove(&folder, &site.source, seen, || self.check_finished(attempt));
        match &removed {
            Ok(()) => crate::log!(
                "work files: {}: {} scratch files removed",
                site.folder.path(),
                seen.files
            ),
            Err(e) => crate::log!("work files: {}: {e}", site.folder.path()),
        }
        removed
    }

    fn scratch_folder(&self, attempt: AttemptId) -> Result<Option<(super::Site, WorkFolder)>, ScratchError> {
        let site = self.site(attempt)?;
        let (paths, path) = (&self.config().paths, site.folder.path());
        match WorkFolder::open(&site.source, &path, paths, &self.base_env, Limits::WORK_FOLDER) {
            Ok(folder) => Ok(Some((site, folder))),
            Err(FolderRefusal::Missing { .. }) => Ok(None),
            Err(why) => Err(why.into()),
        }
    }

    fn check_finished(&self, attempt: AttemptId) -> Result<(), ScratchError> {
        let records = self.records.all();
        check_finished(&lock(&self.state), &records, attempt)
    }
}

/// Removes what the user `seen` of `folder`, once `still_finished` says so with it out of the way. Work that began before has it
/// back. Work that begins after that makes its own.
fn remove(
    folder: &WorkFolder,
    source: &CheckoutPlace,
    seen: &Scratch,
    still_finished: impl FnOnce() -> Result<(), ScratchError>,
) -> Result<(), ScratchError> {
    let Some(aside) = folder.set_scratch_aside(source, seen)? else {
        return Ok(());
    };
    if let Err(why) = still_finished() {
        aside.put_back()?;
        return Err(why);
    }
    Ok(aside.remove()?)
}

/// Refuses an attempt whose item isn't finished, or that one of the sessions `records` still runs for.
fn check_finished(state: &State, records: &[Record], attempt: AttemptId) -> Result<(), ScratchError> {
    let unknown = || WorkFilesError::UnknownAttempt;
    let item = state.attempt_item(attempt)?.ok_or_else(unknown)?;
    let item = state.item(item)?.ok_or_else(unknown)?;
    match item.state.state() {
        ItemState::Done | ItemState::Canceled => {}
        ItemState::Backlog | ItemState::Todo | ItemState::InProgress => {
            return Err(ScratchError::NotFinished { item: item.number });
        }
    }
    // Until sessions start from items (#1133), a session is on an item through the item's copy on the tracker.
    let Some(copy) = state.item_copy(item.id)? else {
        return Ok(());
    };
    let (current, chats) = (state.current_tracker_items()?, state.chats()?);
    let on = |record: &&Record| {
        let its = current.get(&record.key).or(record.item.as_ref());
        its.is_some_and(|item| item.id == copy) || chats_item(&chats, record.owner) == Some(&copy)
    };
    match records.iter().filter(|record| record.placement.runs()).find(on) {
        None => Ok(()),
        Some(record) => Err(ScratchError::Worked {
            item: item.number,
            session: match &record.title {
                Some(title) => format!("\"{title}\""),
                None => record.key.to_string(),
            },
        }),
    }
}

/// The issue that `owner`'s chat is about.
fn chats_item(chats: &[Chat], owner: Owner) -> Option<&TrackerItemId> {
    let chat = match owner {
        Owner::Standalone => return None,
        Owner::Chat { chat } => chats.iter().find(|its| its.id == chat)?,
    };
    match &chat.subject {
        ChatSubject::Parent { item, .. } => Some(&item.id),
        ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tests::Fixture, *};
    use crate::{
        launch::Env,
        project::identity::ProjectId,
        relations::TrackerItem,
        session::{Lifecycle, Placement, Run, Step},
        work::{ItemChange, Mover, plain_rules},
        work_files::REMOVED_SCRATCH,
    };

    const COPY: &str = "github:acme/app#12";

    impl Fixture {
        fn with_scratch() -> Self {
            let f = Self::new();
            f.write("plan.md", "the plan");
            f.write("scratch/one", "1");
            f
        }

        fn move_to(&self, to: ItemState) {
            let state = lock(&self.state);
            let item = state.attempt_item(self.site.attempt).unwrap().unwrap();
            let change = ItemChange::State { to, by: Mover::User };
            state.change_item(item, change, &plain_rules(&self.source), 5).unwrap();
        }

        fn check(&self, records: &[Record]) -> Result<(), ScratchError> {
            check_finished(&lock(&self.state), records, self.site.attempt)
        }

        fn work_folder(&self) -> WorkFolder {
            self.folder_of(&self.site)
        }

        fn folder_of(&self, site: &super::super::Site) -> WorkFolder {
            let (source, path) = (&site.source, site.folder.path());
            WorkFolder::open(source, &path, &self.paths(), &Env::default(), Limits::WORK_FOLDER).unwrap()
        }

        /// The item has a copy on a tracker, and session 8 took that one up after another.
        fn with_copy(&self) {
            let db = rusqlite::Connection::open(self.disk.root.join("state/piton.db")).unwrap();
            let project = self.site.project.0;
            db.execute_batch(&format!(
                "INSERT INTO trackers (id, project, provider, place, yes, connected_at) VALUES (1, {project}, 'github', 'github:github.com/acme/app', '{{}}', 1);
                 INSERT INTO tracker_items (id, reference, title) VALUES ('{COPY}', '#12', 'Fix login'), ('github:acme/app#13', '#13', 'Other');
                 INSERT INTO remote_items (tracker, project, item, remote_id, finished, read_at) SELECT 1, {project}, item, '{COPY}', 1, 1 FROM attempts;
                 INSERT INTO session_tracker_items (session, position, tracker_item, taken_at) VALUES (8, 1, 'github:acme/app#13', 1), (8, 2, '{COPY}', 2), (9, 1, '{COPY}', 1), (9, 2, 'github:acme/app#13', 2);"
            ))
            .unwrap();
        }
    }

    fn tracked(id: &str) -> TrackerItem {
        TrackerItem {
            id: TrackerItemId::parse(id).unwrap(),
            reference: None,
            title: "Fix login".into(),
            url: None,
        }
    }

    fn session(key: u64, owner: Owner, item: Option<&str>, lifecycle: Lifecycle) -> Record {
        Record {
            key,
            owner,
            project: "/p/app".into(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: crate::session::StartedBy::User,
            title: (key != 7).then(|| format!("Session {key}")),
            item: item.map(tracked),
            placement: Placement::Source { lifecycle },
            created_at: 1,
            updated_at: 1,
            message_at: None,
            model: None,
        }
    }

    #[test]
    fn only_finished_work_is_looked_at() {
        let f = Fixture::with_scratch();
        for to in [
            ItemState::InProgress,
            ItemState::Done,
            ItemState::Todo,
            ItemState::Canceled,
        ] {
            f.move_to(to);
            match to {
                ItemState::Done | ItemState::Canceled => f.check(&[]).unwrap(),
                ItemState::Backlog | ItemState::Todo | ItemState::InProgress => {
                    assert_eq!(
                        f.check(&[]).unwrap_err().to_string(),
                        "P-1 isn't finished, so its scratch files stay"
                    );
                }
            }
        }
        let unknown = check_finished(&lock(&f.state), &[], AttemptId(99)).unwrap_err();
        assert!(matches!(unknown, ScratchError::Files(WorkFilesError::UnknownAttempt)));
    }

    #[test]
    fn a_session_that_runs_for_it_holds_it() {
        let f = Fixture::with_scratch();
        f.move_to(ItemState::Done);
        f.with_copy();
        let subject = |item: &str| ChatSubject::Parent {
            project: ProjectId(f.site.project.0),
            item: tracked(item),
        };
        let chat = |item: &str| lock(&f.state).chat_for(&subject(item), 1).unwrap().id;
        let (about, elsewhere) = (chat(COPY), chat("github:acme/app#13"));
        let live = || Lifecycle::Live {
            file: "/s/a.jsonl".into(),
        };
        let resuming = Lifecycle::Creating {
            run: Run::Resume {
                file: "/s/a.jsonl".into(),
            },
            step: Step::Launch,
        };
        let stopped = || Lifecycle::Stopped {
            file: "/s/a.jsonl".into(),
        };
        let alone = Owner::Standalone;
        for (record, holds) in [
            (session(7, alone, Some(COPY), live()), Some("session 7 still")),
            (session(7, alone, Some(COPY), resuming), Some("session 7 still")),
            (session(8, alone, None, live()), Some("session \"Session 8\" still")),
            (
                session(1, Owner::Chat { chat: about }, None, live()),
                Some("\"Session 1\""),
            ),
            (session(7, alone, Some(COPY), stopped()), None),
            (session(8, alone, None, stopped()), None),
            (session(9, alone, Some(COPY), live()), None),
            (session(1, Owner::Chat { chat: elsewhere }, None, live()), None),
            (session(1, alone, None, live()), None),
        ] {
            let held = f.check(std::slice::from_ref(&record)).err().map(|why| why.to_string());
            match holds {
                None => assert_eq!(held, None, "{record:?}"),
                Some(said) => assert!(held.as_ref().is_some_and(|held| held.contains(said)), "{held:?}"),
            }
        }
    }

    /// The user reopens the item at the last moment: its agent finds everything as it was.
    #[test]
    fn work_reopened_meanwhile_has_its_files_back() {
        let f = Fixture::with_scratch();
        f.move_to(ItemState::Done);
        let folder = f.work_folder();
        let seen = folder.scratch().unwrap().unwrap();
        let removed = remove(&folder, &f.site.source, &seen, || {
            assert_eq!(f.file("scratch/one"), None, "it's out of the way");
            f.move_to(ItemState::Todo);
            f.check(&[])
        });
        assert!(matches!(removed, Err(ScratchError::NotFinished { .. })), "{removed:?}");
        assert_eq!(f.file("scratch/one").unwrap(), "1");
        // Finished again, it's the same offer, and what's made while it's removed stays.
        f.move_to(ItemState::Done);
        assert_eq!(folder.scratch().unwrap().unwrap(), seen);
        remove(&folder, &f.site.source, &seen, || {
            f.check(&[])?;
            f.write("scratch/new", "new");
            Ok(())
        })
        .unwrap();
        assert_eq!(
            (f.file("scratch/one"), f.file("scratch/new").unwrap()),
            (None, "new".into())
        );
        assert_eq!(f.file("plan.md").unwrap(), "the plan");
    }

    #[test]
    fn each_attempt_has_its_own() {
        let f = Fixture::with_scratch();
        let second = f.second_attempt();
        f.write("attempt-2/scratch/two", "22");
        f.move_to(ItemState::Done);
        let folder = f.folder_of(&second);
        let seen = folder.scratch().unwrap().unwrap();
        assert_eq!((seen.files, seen.bytes), (1, 2));
        remove(&folder, &second.source, &seen, || f.check(&[])).unwrap();
        assert_eq!(
            (f.file("attempt-2/scratch/two"), f.file("scratch/one").unwrap()),
            (None, "1".into())
        );
    }

    /// A session starts for it right after the folder was moved.
    #[test]
    fn work_that_starts_meanwhile_has_its_files_back() {
        let f = Fixture::with_scratch();
        f.move_to(ItemState::Done);
        f.with_copy();
        let folder = f.work_folder();
        let seen = folder.scratch().unwrap().unwrap();
        let starting = Lifecycle::Creating {
            run: Run::Resume {
                file: "/s/a.jsonl".into(),
            },
            step: Step::Launch,
        };
        let started = session(7, Owner::Standalone, Some(COPY), starting);
        f.check(&[]).unwrap();
        let removed = remove(&folder, &f.site.source, &seen, || f.check(&[started]));
        assert!(matches!(removed, Err(ScratchError::Worked { .. })), "{removed:?}");
        assert_eq!(f.file("scratch/one").unwrap(), "1");
    }

    /// What a stopped removal left doesn't use up what a pass looks at, and isn't saved.
    #[test]
    fn a_pass_doesnt_look_into_what_is_left_of_a_removal() {
        let mut f = Fixture::with_scratch();
        f.saver.limits.entries = 5;
        for n in 0..10 {
            f.write(&format!("{REMOVED_SCRATCH}/{n}.md"), "x");
        }
        f.save();
        assert_eq!(f.problems(), []);
        assert_eq!(f.documents().len(), 1);
    }
}
