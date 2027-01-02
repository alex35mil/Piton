//! One pass over an attempt's work folder: what its files have is taken into the state, and documents that show something
//! else by then are written back. Also making a folder ready, with the files that Piton has of it. Passes run one at a time:
//! each holds [`Saver::passing`], and the state only between reading files and asking Git.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::{
    config::Paths,
    launch::Env,
    project::{
        identity::{FolderId, ProjectId},
        place::CheckoutPlace,
        private_files::{Over, RuleAdded, WorkFileWrite, WriteFailed, open_work_folder, write_work_files},
    },
    session::{lock, now_ms},
    state::{State, StateError},
    work::AttemptId,
    work_files::{
        AttemptFolder, ContentId, Contents, Document, Extent, FolderRefusal, KeptAs, Limits, Listing, REMOVED_SCRATCH,
        Refusal, SCRATCH, WorkFolder, WorkPath, attempt_name,
    },
};

/// An attempt's folder, and the source it's in.
#[derive(Debug, Clone)]
pub struct Site {
    pub attempt: AttemptId,
    pub folder: AttemptFolder,
    /// The project's source, just looked at.
    pub source: CheckoutPlace,
    pub source_id: FolderId,
    pub project: ProjectId,
}

/// Something in an attempt's folder that isn't saved, or a document that can't be written there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// In the folder. None: it's about all of it.
    pub path: Option<String>,
    pub message: String,
}

/// When to look again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Next {
    /// At the next change.
    AtAChange,
    /// Something changed during the pass.
    Soon,
    /// Something failed that isn't about the files, such as a full disk.
    Later,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenFailed {
    #[error(transparent)]
    NotSaved(#[from] NotSaved),
    #[error(transparent)]
    Write(#[from] WriteFailed),
    #[error(transparent)]
    State(#[from] StateError),
}

/// Why a folder isn't saved as it is now.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotSaved {
    #[error("the item's files are being changed right now: try again")]
    Changing,
    #[error("the item's files can't be saved: {}", .0.iter().map(|problem| problem.message.as_str()).collect::<Vec<_>>().join("; "))]
    Failed(Vec<Problem>),
}

/// How long opening a folder waits for one that changes.
const OPEN_WITHIN: Duration = Duration::from_secs(5);

/// Between two passes of somebody who waits.
const AGAIN: Duration = Duration::from_millis(50);

pub struct Saver {
    state: Arc<Mutex<State>>,
    contents: Contents,
    pub(super) limits: Limits,
    /// Held for a whole pass.
    passing: Mutex<HashMap<AttemptId, Seen>>,
    /// What the last pass over each folder couldn't do. None of a folder without problems.
    problems: Mutex<HashMap<AttemptId, Vec<Problem>>>,
    /// Every document text a pass read, before anything was done with it.
    #[cfg(test)]
    pub(super) read: Mutex<Vec<String>>,
}

/// The files of a folder as they were when they were last read, by size and time: the same ones aren't read again.
type Seen = HashMap<WorkPath, (u64, (i64, i64))>;

/// What a pass has come to.
struct Pass {
    next: Next,
    problems: Vec<Problem>,
}

impl Pass {
    fn again(&mut self, next: Next) {
        self.next = self.next.max(next);
    }

    fn refused(&mut self, path: &str, why: &Refusal) {
        match why {
            // It's looked at again, and is either settled or gone by then.
            Refusal::Changing | Refusal::Gone => self.again(Next::Soon),
            Refusal::Link
            | Refusal::HardLinked { .. }
            | Refusal::NotAFile(_)
            | Refusal::NotAFolder
            | Refusal::OtherVolume
            | Refusal::Elsewhere { .. }
            | Refusal::NotText
            | Refusal::TooLarge { .. }
            | Refusal::FolderTooLarge { .. }
            | Refusal::TooManyFiles { .. }
            | Refusal::TooDeep { .. }
            | Refusal::Unreadable { .. } => self.problem(Some(path), why.to_string()),
        }
    }

    fn problem(&mut self, path: Option<&str>, message: String) {
        self.problems.push(Problem {
            path: path.map(str::to_string),
            message,
        });
    }

    /// The state database or the state folder failed.
    fn failed(&mut self, path: Option<&str>, error: impl std::fmt::Display) {
        self.problem(path, format!("Piton can't keep it: {error}"));
        self.again(Next::Later);
    }
}

impl Saver {
    pub fn new(state: Arc<Mutex<State>>, contents: Contents) -> Self {
        Self {
            state,
            contents,
            limits: Limits::WORK_FOLDER,
            passing: Mutex::default(),
            problems: Mutex::default(),
            #[cfg(test)]
            read: Mutex::default(),
        }
    }

    pub fn problems(&self, attempt: AttemptId) -> Vec<Problem> {
        lock(&self.problems).get(&attempt).cloned().unwrap_or_default()
    }

    pub fn read_content(&self, content: &ContentId) -> std::io::Result<Vec<u8>> {
        self.contents.read(content)
    }

    /// Saves what the folder has, and writes what it should have.
    pub fn save(&self, site: &Site, paths: &Paths, env: &Env) -> Next {
        let mut passing = lock(&self.passing);
        self.pass(site, passing.entry(site.attempt).or_default(), paths, env)
    }

    /// Saves the folder and waits until nothing in it is left to save, at most `limit`. What can't be saved is answered: it stays
    /// that way until somebody changes it.
    pub fn save_all(&self, site: &Site, paths: &Paths, env: &Env, limit: Duration) -> Result<Vec<Problem>, NotSaved> {
        let until = Instant::now() + limit;
        loop {
            match self.save(site, paths, env) {
                Next::AtAChange => return Ok(self.problems(site.attempt)),
                Next::Later => return Err(NotSaved::Failed(self.problems(site.attempt))),
                Next::Soon if Instant::now() >= until => return Err(NotSaved::Changing),
                Next::Soon => std::thread::sleep(AGAIN),
            }
        }
    }

    /// Makes the folder ready for an agent in `place`: the source, or one of its workers, which the caller checked to be the
    /// project's. A folder that isn't there, or has
    /// nothing left of the attempt's, gets all that Piton has of it.
    pub fn open(
        &self,
        site: &Site,
        place: &CheckoutPlace,
        paths: &Paths,
        env: &Env,
    ) -> Result<(PathBuf, Vec<RuleAdded>), OpenFailed> {
        let mut passing = lock(&self.passing);
        let seen = passing.entry(site.attempt).or_default();
        let until = Instant::now() + OPEN_WITHIN;
        let gone = loop {
            match self.listed(site, paths, env) {
                Err(FolderRefusal::Missing { .. }) => break true,
                Ok((_, Ok(listing))) => break nothing_left(&listing),
                // Nobody can tell yet, and files that are missing would stay so.
                Ok((_, Err(Refusal::Changing | Refusal::Gone)))
                | Err(FolderRefusal::Refused {
                    why: Refusal::Changing | Refusal::Gone,
                    ..
                }) if Instant::now() < until => std::thread::sleep(AGAIN),
                Ok((_, Err(Refusal::Changing | Refusal::Gone)))
                | Err(FolderRefusal::Refused {
                    why: Refusal::Changing | Refusal::Gone,
                    ..
                }) => return Err(NotSaved::Changing.into()),
                // It's there, and the pass says what's wrong with it.
                Ok((_, Err(_))) | Err(_) => break false,
            }
        };
        let path = site.folder.path();
        let added = open_work_folder(place, path.as_str())?;
        if gone {
            seen.clear();
            lock(&self.state).folder_gone(site.attempt, site.source_id)?;
            self.restore_files(site)?;
        }
        while self.pass(site, seen, paths, env) == Next::Soon && Instant::now() < until {
            std::thread::sleep(AGAIN);
        }
        let shared = site.source.source().join(crate::project::SHARED_PATH);
        Ok((shared.join(path.as_str()), added))
    }

    /// Writes the files that aren't documents, where nothing is. Documents are the pass's.
    fn restore_files(&self, site: &Site) -> Result<(), OpenFailed> {
        let files = lock(&self.state).item_files(site.attempt)?;
        // Together, since Git is asked each time, but not all in memory at once.
        let mut waiting: Vec<(String, Vec<u8>)> = Vec::new();
        let mut bytes = 0;
        let write = |waiting: &[(String, Vec<u8>)]| {
            let writes: Vec<WorkFileWrite<'_>> = waiting
                .iter()
                .map(|(path, content)| WorkFileWrite {
                    path,
                    content,
                    over: Over::Exactly(None),
                })
                .collect();
            write_work_files(&site.source, &writes).map(|outcomes| {
                for (path, outcome) in waiting.iter().zip(outcomes) {
                    if let Err(e) = outcome {
                        crate::log!("work files: {} isn't written again: {e}", path.0);
                    }
                }
            })
        };
        for file in files.iter().filter(|file| file.removed_at.is_none()) {
            match self.contents.read(&file.content) {
                Ok(content) => {
                    bytes += content.len();
                    waiting.push((below(site, &file.path), content));
                }
                Err(e) => crate::log!("work files: {} isn't written again: {e}", below(site, &file.path)),
            }
            if bytes > self.limits.file as usize {
                write(&waiting)?;
                waiting.clear();
                bytes = 0;
            }
        }
        write(&waiting)?;
        Ok(())
    }

    /// The open folder, and what's in it.
    fn listed(
        &self,
        site: &Site,
        paths: &Paths,
        env: &Env,
    ) -> Result<(WorkFolder, Result<Listing, Refusal>), FolderRefusal> {
        let folder = WorkFolder::open(&site.source, &site.folder.path(), paths, env, self.limits)?;
        // Later attempts are in the first one's folder.
        let later = match site.folder.attempt {
            1 => lock(&self.state).last_attempt(site.attempt).unwrap_or(1),
            _ => 1,
        };
        let others: Vec<String> = (2..=later).map(attempt_name).collect();
        let mut skipped = vec![SCRATCH, REMOVED_SCRATCH];
        skipped.extend(others.iter().map(String::as_str));
        let listing = folder.list(&skipped);
        Ok((folder, listing))
    }

    fn pass(&self, site: &Site, seen: &mut Seen, paths: &Paths, env: &Env) -> Next {
        let mut pass = Pass {
            next: Next::AtAChange,
            problems: Vec::new(),
        };
        match self.listed(site, paths, env) {
            // Nothing was written yet, or all of it is gone: then it's written again when the folder is opened.
            Err(FolderRefusal::Missing { .. }) => seen.clear(),
            Err(FolderRefusal::Refused {
                why: Refusal::Changing | Refusal::Gone,
                ..
            })
            | Ok((_, Err(Refusal::Changing | Refusal::Gone))) => pass.again(Next::Soon),
            Err(refusal) => pass.problem(None, refusal.to_string()),
            Ok((_, Err(why))) => pass.problem(None, why.to_string()),
            Ok((mut folder, Ok(listing))) => {
                if let Err(e) = self.settle(site, &mut folder, &listing, seen, &mut pass) {
                    pass.failed(None, e);
                }
            }
        }
        self.tell(site, pass.problems);
        pass.next
    }

    fn settle(
        &self,
        site: &Site,
        folder: &mut WorkFolder,
        listing: &Listing,
        seen: &mut Seen,
        pass: &mut Pass,
    ) -> Result<(), StateError> {
        for refused in &listing.refused {
            match KeptAs::of(&refused.name) {
                KeptAs::Document | KeptAs::File => pass.refused(&refused.name, &refused.why),
                KeptAs::Nothing => {}
            }
        }
        if let Extent::Cut { looked_at } = listing.extent {
            pass.problem(
                None,
                format!("the folder has more than {looked_at} entries, and the rest isn't saved"),
            );
        }
        let (documents, files) = {
            let state = lock(&self.state);
            (
                state.documents(site.attempt, site.source_id)?,
                state.item_files(site.attempt)?,
            )
        };
        // An emptied folder is as good as gone. Without anything Piton had put or found there, it's only new.
        let had_some = documents
            .iter()
            .any(|doc| doc.removed_at.is_none() && doc.in_folder.is_some())
            || files.iter().any(|file| file.removed_at.is_none());
        if nothing_left(listing) && had_some {
            seen.clear();
            return Ok(());
        }
        let documents: BTreeMap<&WorkPath, &Document> = documents.iter().map(|doc| (&doc.path, doc)).collect();

        for file in &listing.files {
            let kept_as = KeptAs::of(file.path.as_str());
            let stamp = (file.size, file.changed);
            let unsettled = documents
                .get(&file.path)
                .is_some_and(|doc| doc.owes_file() || doc.folder_conflict().is_some());
            if kept_as == KeptAs::Nothing || (seen.get(&file.path) == Some(&stamp) && !unsettled) {
                continue;
            }
            let content = match folder.read(&file.path) {
                Ok(read) => read.content,
                Err(why) => {
                    seen.remove(&file.path);
                    pass.refused(file.path.as_str(), &why);
                    continue;
                }
            };
            #[cfg(test)]
            if let (KeptAs::Document, Ok(text)) = (kept_as, std::str::from_utf8(&content)) {
                lock(&self.read).push(text.into());
            }
            let taken = match kept_as {
                KeptAs::Nothing => Ok(()),
                KeptAs::File => self.take_file(site, &file.path, &content),
                KeptAs::Document => match std::str::from_utf8(&content) {
                    Ok(text) => lock(&self.state)
                        .take_in_document(site.attempt, site.source_id, &file.path, text, now_ms())
                        .map_err(|e| e.to_string()),
                    // Read again each time, so that it's said as long as it's so.
                    Err(_) => {
                        pass.problem(Some(file.path.as_str()), "it isn't text (UTF-8)".into());
                        seen.remove(&file.path);
                        continue;
                    }
                },
            };
            match taken {
                Ok(()) => {
                    seen.insert(file.path.clone(), stamp);
                }
                Err(e) => {
                    seen.remove(&file.path);
                    pass.failed(Some(file.path.as_str()), e);
                }
            }
        }

        if listing.extent == Extent::Whole {
            let there: BTreeSet<&WorkPath> = listing.files.iter().map(|file| &file.path).collect();
            // What's refused is there, and so may be anything in a folder that is.
            let gone = |path: &WorkPath| {
                let refused = listing.refused.iter().any(|refused| {
                    let rest = path.as_str().strip_prefix(&refused.name);
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                });
                !there.contains(path) && !refused
            };
            let state = lock(&self.state);
            for doc in documents.values() {
                if doc.removed_at.is_none() && gone(&doc.path) {
                    state.document_gone(doc, site.source_id, now_ms())?;
                }
            }
            for file in &files {
                if file.removed_at.is_none() && gone(&file.path) {
                    state.item_file_gone(site.attempt, &file.path, now_ms())?;
                }
            }
            drop(state);
            seen.retain(|path, _| there.contains(path));
        }
        self.write_back(site, pass)
    }

    fn take_file(&self, site: &Site, path: &WorkPath, content: &[u8]) -> Result<(), String> {
        let id = ContentId::of(content);
        self.contents.put(&id, content).map_err(|e| e.to_string())?;
        let replaced = lock(&self.state).keep_item_file(site.attempt, path, &id, content.len() as u64, now_ms());
        if let Some(replaced) = replaced.map_err(|e| e.to_string())? {
            self.contents.remove(&replaced);
        }
        Ok(())
    }

    /// Writes the documents that show another revision than their files have, each only over the text Piton knows there.
    fn write_back(&self, site: &Site, pass: &mut Pass) -> Result<(), StateError> {
        struct Owed {
            doc: Document,
            path: String,
            text: String,
            had: Option<String>,
        }
        let owed = {
            let state = lock(&self.state);
            let mut owed = Vec::new();
            for doc in state.documents(site.attempt, site.source_id)? {
                if !doc.owes_file() {
                    continue;
                }
                let Some(text) = state.document_text(doc.id, doc.shown)? else {
                    continue;
                };
                let had = match doc.in_folder {
                    Some(had) => state.document_text(doc.id, had)?,
                    None => None,
                };
                owed.push(Owed {
                    path: below(site, &doc.path),
                    doc,
                    text,
                    had,
                });
            }
            owed
        };
        let writes: Vec<WorkFileWrite<'_>> = owed
            .iter()
            .map(|owed| WorkFileWrite {
                path: &owed.path,
                content: owed.text.as_bytes(),
                over: Over::Exactly(owed.had.as_deref()),
            })
            .collect();
        let outcomes = match write_work_files(&site.source, &writes) {
            Ok(outcomes) => outcomes,
            Err(e) => {
                pass.problem(None, format!("changed documents aren't written to the folder: {e}"));
                return Ok(());
            }
        };
        for (owed, outcome) in owed.iter().zip(outcomes) {
            match outcome {
                Ok(()) => lock(&self.state).gave_document(owed.doc.id, site.source_id, owed.doc.shown)?,
                // Somebody was faster: what they wrote is taken in first.
                Err(WriteFailed::Edited { .. }) => pass.again(Next::Soon),
                Err(e) => pass.problem(
                    Some(owed.doc.path.as_str()),
                    format!("its change isn't written to the folder: {e}"),
                ),
            }
        }
        Ok(())
    }

    /// Keeps the problems, and logs them when they're others than before.
    fn tell(&self, site: &Site, problems: Vec<Problem>) {
        let mut kept = lock(&self.problems);
        let before = kept.get(&site.attempt).map(Vec::as_slice).unwrap_or_default();
        if before == problems {
            return;
        }
        let folder = site.folder.path();
        for Problem { path, message } in &problems {
            match path {
                Some(path) => crate::log!("work files: {folder}/{path}: {message}"),
                None => crate::log!("work files: {folder}: {message}"),
            }
        }
        match problems.is_empty() {
            true => drop(kept.remove(&site.attempt)),
            false => drop(kept.insert(site.attempt, problems)),
        }
        // The item's page shows them. Never with both locks.
        drop(kept);
        lock(&self.state).work_changed();
    }
}

/// Whether a folder has nothing of its attempt's. It's taken for one that's gone: who empties a folder didn't decide
/// about each file.
fn nothing_left(listing: &Listing) -> bool {
    let kept = |path: &str| KeptAs::of(path) != KeptAs::Nothing;
    listing.extent == Extent::Whole
        && !listing.files.iter().any(|file| kept(file.path.as_str()))
        && !listing.refused.iter().any(|refused| kept(&refused.name))
}

/// `path` in the attempt's folder, below the shared folder.
fn below(site: &Site, path: &WorkPath) -> String {
    format!("{}/{path}", site.folder.path())
}
