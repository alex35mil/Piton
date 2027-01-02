//! Items' work folders across the daemon (`crate::work_files` has the model): opening one when work starts, saving what
//! agents write there, and edits from the apps and tools. `saving.rs` is one pass over a folder, `watching.rs` when one runs,
//! and `scratch.rs` removes the scratch files of finished work.
//!
//! An attempt's folder is found by its number: its project, where that one's source is now, and whether that source is still
//! the project's. Everything here reads files or asks Git: call it from a blocking task.
//!
//! **Lock order:** a pass's (`Saver`), then the state's. Nobody who holds the state's calls anything here.

mod saving;
mod scratch;
#[cfg(test)]
mod tests;
mod watching;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::sync::mpsc::UnboundedReceiver;

pub use self::saving::Problem;
use self::{
    saving::{Next, NotSaved, OpenFailed, Saver, Site},
    watching::{Changed, Watching},
};
use super::Daemon;
use crate::{
    project::{
        SHARED_PATH,
        identity::{FolderId, ProjectId},
        place::{CheckoutPlace, PlaceRefusal},
        private_files::RuleAdded,
    },
    session::{lock, now_ms},
    state::{ChangeKey, DocumentError, DocumentRefusal, State, StateError},
    work::{AttemptId, ItemId, ItemState, Writer},
    work_files::{
        AttemptFolder, ContentId, Contents, Document, DocumentId, DocumentRevision, Edited, ItemFile, KeptAs,
        RevisionNumber, SeenConflict, WORK, WorkPath,
    },
};

/// How long a save that's asked for waits for files that change all the time.
const SAVE_WITHIN: Duration = Duration::from_secs(5);

/// The daemon's part in items' work folders.
pub struct WorkFiles {
    saver: Saver,
    watching: Watching,
    /// Held while scratch files are counted or removed: one at a time.
    scratch: Mutex<()>,
    /// Taken when the watching starts.
    changes: Mutex<Option<UnboundedReceiver<Changed>>>,
}

impl WorkFiles {
    pub fn new(state: Arc<Mutex<State>>, state_dir: &std::path::Path) -> Self {
        let (watching, changes) = Watching::new();
        Self {
            saver: Saver::new(state, Contents::new(state_dir)),
            watching,
            scratch: Mutex::default(),
            changes: Mutex::new(Some(changes)),
        }
    }

    /// What the last pass over the attempt's folder couldn't do.
    pub fn problems(&self, attempt: AttemptId) -> Vec<Problem> {
        self.saver.problems(attempt)
    }
}

/// Why something with a work folder isn't done. The message is for the session and the user.
#[derive(Debug, thiserror::Error)]
pub enum WorkFilesError {
    #[error("there's no such attempt")]
    UnknownAttempt,
    /// The same change came twice at once, and the other one was first.
    #[error("that was done already")]
    AlreadyMade,
    #[error("{path} isn't a document's name: one ends in .md, and isn't in scratch/ or hidden")]
    NotADocument { path: WorkPath },
    #[error(transparent)]
    Place(#[from] PlaceRefusal),
    #[error(transparent)]
    Open(#[from] OpenFailed),
    #[error(transparent)]
    NotSaved(#[from] NotSaved),
    /// An edit or a choice that isn't taken: what the app goes on with is in it.
    #[error(transparent)]
    Document(#[from] DocumentRefusal),
    #[error(transparent)]
    State(#[from] StateError),
}

impl From<DocumentError> for WorkFilesError {
    fn from(error: DocumentError) -> Self {
        match error {
            DocumentError::Refused(refusal) => WorkFilesError::Document(refusal),
            DocumentError::State(error) => WorkFilesError::State(error),
        }
    }
}

/// A work folder that's ready.
#[derive(Debug)]
pub struct OpenedFolder {
    /// In the source. A worker's agent reaches it through its own `.piton/.local` too.
    pub path: PathBuf,
    /// Lines that were missing in the repositories' exclude files. The user is told.
    pub rules_added: Vec<RuleAdded>,
}

/// What Piton has of an attempt's folder.
#[derive(Debug)]
pub struct KeptWorkFiles {
    pub documents: Vec<Document>,
    pub files: Vec<ItemFile>,
    /// What isn't saved, or not written there, and why.
    pub problems: Vec<Problem>,
}

impl Daemon {
    /// Starts saving: watches the projects that are worked on, and looks at all their work, for what changed while no daemon
    /// ran.
    pub(super) fn follow_work_files(self: &Arc<Self>) {
        let Some(changes) = lock(&self.work_files.changes).take() else {
            return;
        };
        let (folders, passes, starting) = (self.clone(), self.clone(), self.clone());
        tokio::spawn(watching::run(
            changes,
            move |project| folders.live_folders(project),
            move |project, folder| passes.save_folder(project, folder),
        ));
        tokio::task::spawn_blocking(move || starting.watch_live_work());
    }

    fn watch_live_work(&self) {
        let live = match lock(&self.state).live_attempts() {
            Ok(live) => live,
            Err(e) => return crate::log!("work files: can't tell what's worked on: {e}"),
        };
        let mut watched = std::collections::BTreeSet::new();
        for (project, attempt) in live {
            if !watched.insert(project) {
                continue;
            }
            match self.site(attempt) {
                Ok(site) => self.watch_work(&site),
                Err(e) => crate::log!("work files: project {project}'s aren't watched: {e}"),
            }
        }
    }

    /// The project is at another place now, and its work folders with it: what's worked on there is watched from now on.
    pub(super) fn follow_moved_work(&self, project: ProjectId) {
        let live = lock(&self.state).live_attempts();
        let attempt = live.map(|live| live.into_iter().find(|(of, _)| *of == project));
        let site = match attempt {
            Ok(None) => return,
            Ok(Some((_, attempt))) => self.site(attempt),
            Err(e) => Err(e.into()),
        };
        match site {
            Ok(site) => self.watch_work(&site),
            Err(e) => crate::log!("work files: project {project}'s aren't watched at its new place: {e}"),
        }
    }

    /// Watches the project's work folders. Without any, there's nothing yet: opening one comes here again.
    fn watch_work(&self, site: &Site) {
        let root = site.source.source().join(SHARED_PATH).join(WORK);
        if root.is_dir() {
            self.work_files.watching.watch(&root, site.project);
        }
    }

    fn live_folders(&self, project: ProjectId) -> Vec<AttemptFolder> {
        let state = lock(&self.state);
        let live = state.live_attempts().unwrap_or_default();
        live.into_iter()
            .filter(|(of, _)| *of == project)
            .filter_map(|(_, attempt)| state.attempt_folder(attempt).ok()?)
            .map(|(_, folder)| folder)
            .collect()
    }

    /// One pass over a folder where something changed. One that's no attempt's isn't Piton's to save.
    fn save_folder(&self, project: ProjectId, folder: AttemptFolder) -> Next {
        let attempt = match lock(&self.state).attempt_in(project, folder) {
            Ok(Some(attempt)) => attempt,
            Ok(None) => return Next::AtAChange,
            Err(e) => {
                crate::log!("work files: can't tell whose {} is: {e}", folder.path());
                return Next::Later;
            }
        };
        match self.site(attempt) {
            Ok(site) => self.pass(&site),
            Err(e) => {
                crate::log!("work files: {} isn't saved: {e}", folder.path());
                Next::AtAChange
            }
        }
    }

    fn pass(&self, site: &Site) -> Next {
        self.work_files.saver.save(site, &self.config().paths, &self.base_env)
    }

    /// Where the attempt's folder is now.
    fn site(&self, attempt: AttemptId) -> Result<Site, WorkFilesError> {
        let (project, folder) = lock(&self.state)
            .attempt_folder(attempt)?
            .ok_or(WorkFilesError::UnknownAttempt)?;
        let kept = lock(&self.state)
            .project(project)?
            .ok_or(WorkFilesError::UnknownAttempt)?;
        let source = self.source_of(&kept.path, Some(project))?;
        let source_id = self.project_of(&source)?.folder;
        Ok(Site {
            attempt,
            folder,
            source,
            source_id,
            project,
        })
    }

    /// Makes the attempt's folder ready for an agent in `place`, the project's source or one of its workers, and saves it from
    /// then on. For the moment before a session starts there: its sandbox opens the shared folder that's there then.
    pub fn open_work_folder(&self, place: &CheckoutPlace, attempt: AttemptId) -> Result<OpenedFolder, WorkFilesError> {
        let site = self.site(attempt)?;
        let place = self.belongs(place.clone(), Some(site.project))?;
        let paths = &self.config().paths;
        let (path, rules_added) = self.work_files.saver.open(&site, &place, paths, &self.base_env)?;
        self.watch_work(&site);
        self.look_again(attempt)?;
        Ok(OpenedFolder { path, rules_added })
    }

    /// Saves the attempt's folder as it is now. For whoever goes on with what's saved: before a stage is reported, something
    /// is published, or the attempt ends. An error says that it isn't saved, so they don't go on. What's answered are the files
    /// that can't be saved as they are, such as one that's too large.
    pub fn save_work_files(&self, attempt: AttemptId) -> Result<Vec<Problem>, WorkFilesError> {
        let site = self.site(attempt)?;
        let paths = &self.config().paths;
        let saved = self
            .work_files
            .saver
            .save_all(&site, paths, &self.base_env, SAVE_WITHIN);
        if saved.is_err() {
            self.look_again(attempt)?;
        }
        Ok(saved?)
    }

    /// Before `item` is moved to `to`, whoever moves it: closing it ends its attempts, so what their folders have now is saved first.
    /// An error says that it isn't, so the item isn't moved. Not with the state's lock.
    pub(super) fn save_before_move(&self, item: ItemId, to: ItemState) -> Result<(), WorkFilesError> {
        match to {
            ItemState::Backlog | ItemState::Todo | ItemState::InProgress => return Ok(()),
            ItemState::Done | ItemState::Canceled => {}
        }
        let attempts = lock(&self.state).live_attempts_at(item)?;
        for attempt in attempts {
            self.save_work_files(attempt)?;
        }
        Ok(())
    }

    fn look_again(&self, attempt: AttemptId) -> Result<(), WorkFilesError> {
        if let Some((project, folder)) = lock(&self.state).attempt_folder(attempt)? {
            self.work_files.watching.look(Changed::Folder(project, folder));
        }
        Ok(())
    }

    /// An edit from an app or a tool, made from the revision `base`: none for a new document. It's saved also when the folder
    /// can't be written now; its file gets it with the next pass that can. `key` is an app's own for it, kept with it.
    pub fn edit_document(
        &self,
        attempt: AttemptId,
        path: &WorkPath,
        base: Option<RevisionNumber>,
        text: &str,
        writer: &Writer,
        key: Option<&ChangeKey>,
    ) -> Result<Edited, WorkFilesError> {
        match KeptAs::of(path.as_str()) {
            KeptAs::Document => {}
            KeptAs::File | KeptAs::Nothing => return Err(WorkFilesError::NotADocument { path: path.clone() }),
        }
        // The file's newest text first: the edit is put together with that one.
        match self.site(attempt) {
            Ok(site) => drop(self.pass(&site)),
            Err(e) => crate::log!("work files: {path} is saved without its file: {e}"),
        }
        let source = self.attempt_source(attempt)?;
        let at = now_ms();
        let edited = self.keep_with(key, at, attempt, |state| {
            state.edit_document(attempt, source, path, base, (text, writer), at)
        })?;
        self.look_again(attempt)?;
        Ok(edited)
    }

    /// The user's choice for a conflict: one of the two texts, or their own. `seen` is what they chose between: when the file or
    /// the document went on since, it's refused, and they look again.
    /// `attempt` is whose document it is, and `key` as in [`Daemon::edit_document`].
    pub fn settle_document(
        &self,
        attempt: AttemptId,
        seen: SeenConflict,
        text: &str,
        writer: &Writer,
        key: Option<&ChangeKey>,
    ) -> Result<(), WorkFilesError> {
        let at = now_ms();
        self.keep_with(key, at, attempt, |state| {
            state.settle_document(seen, (text, writer), at)
        })?;
        self.look_again(attempt)
    }

    /// Makes `change` to one of `attempt`'s documents, with an app's `key` for it in the same transaction. The caller looked
    /// whether the key was applied already.
    fn keep_with<T>(
        &self,
        key: Option<&ChangeKey>,
        at: u64,
        attempt: AttemptId,
        change: impl FnOnce(&State) -> Result<T, DocumentError>,
    ) -> Result<T, WorkFilesError> {
        let state = lock(&self.state);
        let Some(key) = key else {
            return Ok(change(&state)?);
        };
        let item = state.attempt_item(attempt)?.ok_or(WorkFilesError::UnknownAttempt)?;
        let mut made = None;
        state.once(key, at, || {
            made = Some(change(&state)?);
            Ok::<_, DocumentError>(item)
        })?;
        made.ok_or(WorkFilesError::AlreadyMade)
    }

    fn attempt_source(&self, attempt: AttemptId) -> Result<FolderId, WorkFilesError> {
        let source = lock(&self.state).attempt_source(attempt)?;
        source.ok_or(WorkFilesError::UnknownAttempt)
    }

    /// What Piton has of the attempt's folder, as last saved, also when the project can't be reached.
    pub fn kept_work_files(&self, attempt: AttemptId) -> Result<KeptWorkFiles, WorkFilesError> {
        let source = self.attempt_source(attempt)?;
        let state = lock(&self.state);
        Ok(KeptWorkFiles {
            documents: state.documents(attempt, source)?,
            files: state.item_files(attempt)?,
            problems: self.work_files.saver.problems(attempt),
        })
    }

    /// A document's revisions, the oldest first.
    pub fn document_revisions(&self, document: DocumentId) -> Result<Vec<DocumentRevision>, StateError> {
        lock(&self.state).document_revisions(document)
    }

    pub fn document_text(&self, document: DocumentId, revision: RevisionNumber) -> Result<Option<String>, StateError> {
        lock(&self.state).document_text(document, revision)
    }

    pub fn work_file_content(&self, content: &ContentId) -> std::io::Result<Vec<u8>> {
        self.work_files.saver.read_content(content)
    }
}
