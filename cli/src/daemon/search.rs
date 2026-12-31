//! Searching every session (`sessions.search`): which pi files there are and whose they are, the one thread that keeps
//! the index of them current ([`crate::search::index`]), and what a result says about where it is and where it opens.
//!
//! The files are the ones of the sessions Piton keeps, in any state, of the chats' chains, and those of a project's
//! checkouts no record has (a conversation a session left with a new one, a session run outside Piton). The thread reads
//! one file at a time. It compares them all as the daemon starts and when a search asks, and a session's own file a
//! moment after a message arrives there. A search never waits for it but briefly: it answers from what's indexed, and
//! says when there's more to read.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use serde::Serialize;

use super::{Daemon, chats::chat_name, places::kept_checkout};
use crate::{
    chat::{Chat, ChatId, Place as ChatPlace},
    messages::Recipient,
    project::{identity::ProjectRef, place::CheckoutPlace},
    search::{
        MessageRef, Words,
        index::{FILE, FileOf, Hit, Index, IndexError, Indexed, Reader},
    },
    session::{Owner, Placement, Record, SessionKey, WorkerPlacement, lock},
};

/// The most results one search gives.
const LIMIT: usize = 100;
/// How long after a message its file is read: an agent's messages come one after another.
const SETTLE: Duration = Duration::from_secs(2);
/// How long the last comparison of every file is good for.
const FRESH: Duration = Duration::from_secs(10);
/// How long a search waits for the files to be compared: enough for a few changed ones, not for a first build.
const PATIENCE: Duration = Duration::from_millis(400);

/// What a search found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResults {
    /// Newest first.
    pub results: Vec<SearchResult>,
    /// The words that were looked for, as the apps mark them.
    pub words: Vec<String>,
    /// There are more than these.
    pub more: bool,
    /// Files are still being read: another search may find more.
    pub reading: bool,
}

/// One message of a session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResult {
    /// The session to read it in (`session.watch`), running or not.
    pub session: SessionKey,
    pub place: ResultPlace,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// None for the Assistant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
    #[serde(flatten)]
    pub message: MessageRef,
    /// Its text around the match, on one line.
    pub text: String,
}

/// Where the apps find a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResultPlace {
    /// The session list has it.
    Session,
    /// The list has its chat.
    Chat { chat: ChatId },
    /// Its worker was deleted: it's only to be read.
    Archived,
    /// No record has this file. `resumable`: its checkout is still there, and its project's, as the resume checks it.
    File { file: PathBuf, resumable: bool },
}

/// What the daemon keeps for searching.
pub struct Search {
    asks: Sender<Ask>,
    /// The thread's, until it starts.
    asked: Mutex<Option<Receiver<Ask>>>,
    files: Mutex<Files>,
    /// Whether the thread has nothing left to read of what it was asked.
    idle: tokio::sync::watch::Sender<bool>,
}

/// What the thread is asked.
enum Ask {
    /// Compare every known file.
    All,
    /// A message arrived in this one.
    Changed(PathBuf),
}

#[derive(Default)]
struct Files {
    /// When every file was last compared.
    compared: Option<Instant>,
    /// The files no record has, as last compared.
    unrecorded: HashMap<PathBuf, Unrecorded>,
    /// The session keys such files are read by, each given the first time a search finds it.
    keys: HashMap<PathBuf, SessionKey>,
}

/// A file no record has.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unrecorded {
    project: PathBuf,
    /// Where pi ran.
    cwd: PathBuf,
}

impl Default for Search {
    fn default() -> Self {
        let (asks, asked) = channel();
        Search {
            asks,
            asked: Mutex::new(Some(asked)),
            files: Mutex::default(),
            idle: tokio::sync::watch::Sender::new(false),
        }
    }
}

impl Search {
    /// A message arrived in `file`.
    pub(super) fn changed(&self, file: PathBuf) {
        let _ = self.asks.send(Ask::Changed(file));
    }

    /// Asks for every file to be compared, unless they just were.
    fn refresh(&self) {
        if lock(&self.files).compared.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        self.idle.send_replace(false);
        let _ = self.asks.send(Ask::All);
    }
}

impl Daemon {
    /// Starts the thread that keeps the index current, on every file first. Without an index (its folder can't be
    /// written) searches say so.
    pub(super) fn start_indexing(self: &Arc<Self>) {
        let Some(asked) = lock(&self.search.asked).take() else {
            return;
        };
        let daemon = Arc::downgrade(self);
        let path = self.search_index();
        let started = std::thread::Builder::new()
            .name("search-index".into())
            .spawn(move || match Index::open(&path) {
                Ok(index) => keep_current(&daemon, index, &asked),
                Err(e) => crate::log!("search: can't open the index: {e}"),
            });
        if let Err(e) = started {
            crate::log!("search: can't start indexing: {e}");
        }
    }

    fn search_index(&self) -> PathBuf {
        self.config().state_dir().join(FILE)
    }

    /// The newest messages of any session with every word of `query`.
    pub async fn search_sessions(self: &Arc<Self>, query: &str) -> Result<SearchResults, String> {
        let Some(words) = Words::new(query) else {
            return Ok(SearchResults {
                results: Vec::new(),
                words: Vec::new(),
                more: false,
                reading: false,
            });
        };
        self.search.refresh();
        let mut idle = self.search.idle.subscribe();
        let reading = tokio::time::timeout(PATIENCE, idle.wait_for(|idle| *idle))
            .await
            .is_err();
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut hits = Reader::open(&daemon.search_index())
                .and_then(|reader| reader.search(&words, LIMIT + 1))
                .map_err(|e| e.to_string())?;
            let more = hits.len() > LIMIT;
            hits.truncate(LIMIT);
            Ok(SearchResults {
                results: daemon.results(hits),
                words: words.list().to_vec(),
                more,
                reading,
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// `hits` with where each is; one whose session was deleted since it was indexed is left out.
    fn results(&self, hits: Vec<Hit>) -> Vec<SearchResult> {
        let mut sessions: HashMap<PathBuf, Option<FoundSession>> = HashMap::new();
        hits.into_iter()
            .filter_map(|hit| {
                let found = sessions
                    .entry(hit.file.clone())
                    .or_insert_with(|| self.found(&hit.file))
                    .clone()?;
                Some(SearchResult {
                    session: found.session,
                    place: found.place,
                    title: found.title.or(hit.title),
                    project: found.project,
                    message: hit.message,
                    text: hit.text,
                })
            })
            .collect()
    }

    /// Where the apps find the agent a message references: its session, or the one its chat is read through. None once it
    /// was deleted.
    pub fn find_agent(&self, agent: Recipient) -> Option<FoundSession> {
        match agent {
            Recipient::Session { session } => self.records.get(session).map(|record| self.found_session(&record)),
            Recipient::Chat { chat } => self.found_chat(&self.chat(chat).ok()?),
        }
    }

    fn found_session(&self, record: &Record) -> FoundSession {
        FoundSession {
            project: self.project_ref(&record.project),
            ..FoundSession::session(record)
        }
    }

    fn found_chat(&self, chat: &Chat) -> Option<FoundSession> {
        let found = FoundSession::chat(chat, &self.records.all())?;
        Some(FoundSession {
            project: chat.scope.source().and_then(|source| self.project_ref(source)),
            ..found
        })
    }

    /// Whose conversation `file` is now.
    fn found(&self, file: &Path) -> Option<FoundSession> {
        let chat = {
            let state = lock(&self.state);
            match state.chat_with_file(file) {
                Ok(Some(id)) => state.chat(id).ok().flatten(),
                Ok(None) => None,
                Err(e) => {
                    crate::log!("search: can't tell whose {} is: {e}", file.display());
                    return None;
                }
            }
        };
        if let Some(chat) = chat {
            return self.found_chat(&chat);
        }
        if let Some(record) = self.records.with_file(file) {
            return Some(self.found_session(&record));
        }
        let (unrecorded, session) = {
            let mut files = lock(&self.search.files);
            let unrecorded = files.unrecorded.get(file)?.clone();
            let session = *files
                .keys
                .entry(file.to_path_buf())
                .or_insert_with(|| self.next_key.fetch_add(1, Ordering::Relaxed));
            (unrecorded, session)
        };
        Some(FoundSession {
            session,
            place: ResultPlace::File {
                file: file.to_path_buf(),
                resumable: kept_checkout(&unrecorded.project, &unrecorded.cwd).is_ok(),
            },
            title: None,
            project: self.project_ref(&unrecorded.project),
        })
    }

    /// The file no record has that session key `key` was given to, and its project; `None` once a record has it.
    pub(super) fn unrecorded_file(&self, key: SessionKey) -> Option<(PathBuf, PathBuf)> {
        let files = lock(&self.search.files);
        let (file, _) = files.keys.iter().find(|(_, given)| **given == key)?;
        Some((file.clone(), files.unrecorded.get(file)?.project.clone()))
    }

    /// Every file there is to search, and the ones among them no record has. Reads folders and headers: off the loop.
    fn searched_files(&self) -> (HashMap<PathBuf, FileOf>, HashMap<PathBuf, Unrecorded>) {
        let mut files: HashMap<PathBuf, FileOf> = HashMap::new();
        let mut projects: BTreeSet<PathBuf> = BTreeSet::new();
        {
            let state = lock(&self.state);
            for file in state.chat_files().unwrap_or_default() {
                files.insert(file, FileOf::Chat);
            }
            let used = state.recent_projects(usize::MAX >> 1).unwrap_or_default();
            projects.extend(used.into_iter().map(|project| project.path));
        }
        for record in self.records.standalone() {
            if let Some(file) = record.placement.file() {
                files.entry(file.clone()).or_insert(FileOf::Session);
            }
            projects.insert(record.project);
        }
        let home = self.config().paths.home.clone();
        let mut unrecorded = HashMap::new();
        for project in projects {
            let trusted = CheckoutPlace::kept_source(&project)
                .ok()
                .and_then(|place| self.trust_state(&place.workspace()).ok())
                .is_some_and(|trust| trust.pi_trusts());
            for (file, cwd) in crate::pi::sessions::checkout_files(&project, &self.base_env, &home, trusted) {
                if !files.contains_key(&file) {
                    files.insert(file.clone(), FileOf::Session);
                    unrecorded.insert(
                        file,
                        Unrecorded {
                            project: project.clone(),
                            cwd,
                        },
                    );
                }
            }
        }
        (files, unrecorded)
    }
}

/// A session, and where the apps find it: a search result's, or a referenced agent's (`agent.find`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundSession {
    pub session: SessionKey,
    pub place: ResultPlace,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// None for the Assistant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
}

/// What a session's or a chat's records say; `Daemon::found_session` and `found_chat` add the project.
impl FoundSession {
    fn session(record: &Record) -> FoundSession {
        FoundSession {
            session: record.key,
            place: match archived(record) {
                true => ResultPlace::Archived,
                false => ResultPlace::Session,
            },
            title: record.title.clone(),
            project: None,
        }
    }

    /// A chat's, read through its session (`records` has every session's): its current one, else its last. Only to be
    /// read while its worker is gone, also when the chat is listed again but has no new session yet.
    fn chat(chat: &Chat, records: &[Record]) -> Option<FoundSession> {
        let own = |record: &&Record| match record.owner {
            Owner::Chat { chat: owner } => owner == chat.id,
            Owner::Standalone => false,
        };
        let session = records
            .iter()
            .filter(own)
            .max_by_key(|record| (chat.session == Some(record.key), record.key))?;
        let place = match (chat.place, archived(session)) {
            (ChatPlace::Listed, false) => ResultPlace::Chat { chat: chat.id },
            (ChatPlace::InHistory { .. }, _) | (ChatPlace::Listed, true) => ResultPlace::Archived,
        };
        Some(FoundSession {
            session: session.key,
            place,
            title: Some(chat_name(&chat.scope)),
            project: None,
        })
    }
}

/// Whether the session's worker was deleted.
fn archived(record: &Record) -> bool {
    match &record.placement {
        Placement::Worker {
            worker: WorkerPlacement::Archived { .. },
        } => true,
        Placement::Source { .. }
        | Placement::Worker {
            worker: WorkerPlacement::Active { .. } | WorkerPlacement::Pending { .. },
        } => false,
    }
}

/// The indexing thread: every file, then what it's asked, until the daemon is gone.
fn keep_current(daemon: &Weak<Daemon>, mut index: Index, asked: &Receiver<Ask>) {
    if compare_all(daemon, &mut index).is_none() {
        return;
    }
    while let Ok(ask) = asked.recv() {
        let mut changed = HashSet::new();
        let mut all = false;
        let mut take = |ask: Ask| match ask {
            Ask::All => all = true,
            Ask::Changed(file) => {
                changed.insert(file);
            }
        };
        // A search waits: at once, with whatever else was asked meanwhile. A message can wait for the next ones.
        let mut wait = match &ask {
            Ask::All => Duration::ZERO,
            Ask::Changed(_) => SETTLE,
        };
        take(ask);
        let until = Instant::now() + wait;
        loop {
            match asked.recv_timeout(wait) {
                Ok(ask) => {
                    wait = match &ask {
                        Ask::All => Duration::ZERO,
                        Ask::Changed(_) => wait.min(until.saturating_duration_since(Instant::now())),
                    };
                    take(ask);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if all {
            if compare_all(daemon, &mut index).is_none() {
                return;
            }
            continue;
        }
        for file in changed {
            let Some(daemon) = daemon.upgrade() else { return };
            let of = match lock(&daemon.state).chat_with_file(&file) {
                Ok(Some(_)) => FileOf::Chat,
                Ok(None) | Err(_) => FileOf::Session,
            };
            drop(daemon);
            read(&mut index, &file, of);
        }
    }
}

/// Compares every file there is with the index and reads those that differ, the last changed first: what the user
/// searches for soonest. `None` once the daemon is gone.
fn compare_all(daemon: &Weak<Daemon>, index: &mut Index) -> Option<()> {
    let started = Instant::now();
    let (files, unrecorded) = daemon.upgrade()?.searched_files();
    lock(&daemon.upgrade()?.search.files).unrecorded = unrecorded;
    let compared: Result<Vec<&PathBuf>, IndexError> =
        index.keep_only(&files.keys().cloned().collect()).and_then(|_| {
            files
                .keys()
                .filter_map(|file| {
                    index
                        .outdated(file)
                        .map(|outdated| outdated.then_some(file))
                        .transpose()
                })
                .collect()
        });
    let mut outdated = match compared {
        Ok(outdated) => outdated,
        Err(e) => {
            crate::log!("search: can't compare the files with the index: {e}");
            Vec::new()
        }
    };
    outdated.sort_by_key(|file| std::cmp::Reverse(crate::search::index::stamp(file).map(|(_, modified)| modified)));
    for file in &outdated {
        // The daemon is only held between files, so its shutdown doesn't wait for a long build.
        daemon.upgrade()?;
        read(index, file, files[*file]);
    }
    if !outdated.is_empty() {
        crate::log!(
            "search: read {} of {} files in {:.1?}",
            outdated.len(),
            files.len(),
            started.elapsed()
        );
    }
    let daemon = daemon.upgrade()?;
    lock(&daemon.search.files).compared = Some(Instant::now());
    daemon.search.idle.send_replace(true);
    Some(())
}

/// Reads one file into the index; a failure is logged, and the next comparison tries it again.
fn read(index: &mut Index, file: &Path, of: FileOf) {
    match index.update(file, of) {
        Ok(Indexed::Unchanged | Indexed::Added(_) | Indexed::Whole(_)) => {}
        Err(e) => crate::log!("search: can't index {}: {e}", file.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat::ChatScope,
        session::{Lifecycle, SessionKind},
    };

    fn record(key: SessionKey, owner: Owner, placement: Placement) -> Record {
        Record {
            key,
            owner,
            project: "/p/app".into(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            reviewer: Default::default(),
            gates: Default::default(),
            started_by: crate::session::StartedBy::User,
            title: Some("Login".into()),
            item: None,
            placement,
            created_at: 1,
            updated_at: 1,
            message_at: None,
            model: None,
        }
    }

    fn stopped() -> Placement {
        Placement::Source {
            lifecycle: Lifecycle::Stopped {
                file: "/s/a.jsonl".into(),
            },
        }
    }

    fn deleted() -> Placement {
        Placement::Worker {
            worker: WorkerPlacement::Archived {
                name: "fix".into(),
                file: "/s/a.jsonl".into(),
            },
        }
    }

    fn chat(session: Option<SessionKey>, place: ChatPlace) -> Chat {
        Chat {
            id: 3,
            scope: ChatScope::Project {
                project: "/p/app".into(),
            },
            created_at: 0,
            session,
            chain: Vec::new(),
            place,
            parent_kind: None,
            gates: None,
            models: Default::default(),
        }
    }

    #[test]
    fn a_session_opens_in_the_list_until_its_worker_is_deleted() {
        let listed = record(1, Owner::Standalone, stopped());
        assert_eq!(listed.kind(), SessionKind::Thread);
        assert_eq!(FoundSession::session(&listed).place, ResultPlace::Session);
        let archived = FoundSession::session(&record(1, Owner::Standalone, deleted()));
        assert_eq!(archived.place, ResultPlace::Archived);
        assert_eq!(archived.title.as_deref(), Some("Login"));
    }

    #[test]
    fn a_chat_opens_as_itself_while_its_session_can_run() {
        let owner = Owner::Chat { chat: 3 };
        let other = record(9, Owner::Chat { chat: 4 }, stopped());
        let found = |chat: Chat, records: &[Record]| {
            FoundSession::chat(&chat, records).map(|found| (found.session, found.place))
        };
        let running = [record(1, owner, stopped()), other.clone()];
        assert_eq!(
            found(chat(Some(1), ChatPlace::Listed), &running),
            Some((1, ResultPlace::Chat { chat: 3 }))
        );
        // In History, and listed again before its next message: its session is still the deleted worker's.
        let gone = [record(1, owner, deleted()), other];
        for place in [ChatPlace::InHistory { since: 5 }, ChatPlace::Listed] {
            assert_eq!(
                found(chat(Some(1), place), &gone),
                Some((1, ResultPlace::Archived)),
                "{place:?}"
            );
        }
        assert_eq!(found(chat(None, ChatPlace::Listed), &gone[1..]), None);
    }
}
