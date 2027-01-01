//! Chats: standing conversations the daemon keeps, each about one subject (the app, a project, a parent: an Epic or a parent
//! Task). A chat is opened, not created: it exists for its subject and starts pi on its first prompt. Its pi sessions are
//! internal, owned by the chat (`session::Owner::Chat`). App and project chats run a chain of pi files, rotated
//! ([`rotation`]) and archived ([`archive`]); a parent chat keeps one. Each has an essential memory ([`memory`]). The
//! user's messages carry a stamp for the agent ([`stamp`]). Its models follow the configured default or are its own
//! ([`models`]). See "Chats" in docs/design.md.

pub mod archive;
pub mod memory;
pub mod models;
pub mod rotation;
pub mod stamp;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    config::{
        ConfigDuration,
        tables::chats::{ChatsTable, WriteMode},
    },
    project::identity::{ProjectId, ProjectRef, ScopeId},
    relations::{ParentKind, TrackerItem},
    session::SessionKey,
};

/// A chat's identity in the state database.
pub type ChatId = u64;

/// What a chat is about. There's one chat for each. `P` is how its project is named: whole (`ProjectRef`) in the daemon and in
/// what the apps get, by number (`ProjectId`), which is what it's found by, and by its source checkout in what an agent gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatSubject<P = ProjectRef> {
    /// Piton itself: help with the app and its configuration.
    App,
    Project {
        project: P,
    },
    /// An Epic or parent Task of a project.
    Parent {
        project: P,
        item: TrackerItem,
    },
    /// A scope and its projects. Only the room for it: nothing opens one yet (#1089).
    Scope {
        scope: ScopeId,
    },
}

impl<P> ChatSubject<P> {
    /// None for the Assistant and a scope.
    pub fn project(&self) -> Option<&P> {
        match self {
            ChatSubject::App | ChatSubject::Scope { .. } => None,
            ChatSubject::Project { project } | ChatSubject::Parent { project, .. } => Some(project),
        }
    }
}

impl ChatSubject {
    /// The number of the project it's about.
    pub fn project_id(&self) -> Option<ProjectId> {
        self.project().map(|project| project.id)
    }

    /// The subject as an agent gets it: its project by where its source is, or was.
    pub fn by_path(self) -> ChatSubject<PathBuf> {
        match self {
            ChatSubject::App => ChatSubject::App,
            ChatSubject::Project { project } => ChatSubject::Project { project: project.path },
            ChatSubject::Parent { project, item } => ChatSubject::Parent {
                project: project.path,
                item,
            },
            ChatSubject::Scope { scope } => ChatSubject::Scope { scope },
        }
    }

    /// A thread's settings from its project's resolved `[chats]`.
    pub fn thread_settings(table: &ChatsTable) -> Settings {
        Settings::Thread(ThreadSettings {
            memory: MemorySettings::of(&table.project.memory),
        })
    }

    /// The chat's settings from a resolved `[chats]`.
    pub fn settings(&self, table: &ChatsTable) -> Settings {
        let rotating = |chat: &crate::config::tables::chats::RotatingChat| {
            Settings::Rotating(RotatingSettings {
                idle_gap: chat.idle_gap.unwrap_or(DEFAULT_IDLE_GAP).get(),
                context_budget: match chat.context_budget {
                    Some(crate::config::tables::chats::ContextBudget::Tokens(tokens)) => Budget::Tokens { tokens },
                    Some(crate::config::tables::chats::ContextBudget::Window(_)) | None => Budget::Window,
                },
                carry_over: CarryOver {
                    exchanges: chat.carry_over.exchanges.unwrap_or(DEFAULT_CARRY_OVER_EXCHANGES),
                    message_length: chat.carry_over.message_length.unwrap_or(DEFAULT_CARRY_OVER_CHARS),
                },
                timestamps: chat.timestamps.unwrap_or(true),
                history_search: match chat.history_search.enabled.unwrap_or(true) {
                    true => HistorySearch::On {
                        results: chat.history_search.results.unwrap_or(DEFAULT_SEARCH_HITS),
                        result_length: chat.history_search.result_length.unwrap_or(DEFAULT_SEARCH_CHARS),
                    },
                    false => HistorySearch::Off,
                },
                memory: MemorySettings::of(&chat.memory),
            })
        };
        match self {
            // A scope's has no settings of its own yet.
            ChatSubject::App | ChatSubject::Scope { .. } => rotating(&table.assistant),
            ChatSubject::Project { .. } => rotating(&table.project),
            ChatSubject::Parent { .. } => Settings::Parent(ParentSettings {
                timestamps: table.workstream.timestamps.unwrap_or(true),
                memory: MemorySettings::of(&table.workstream.memory),
            }),
        }
    }
}

/// The research's defaults (#239): past a provider's prompt-cache lifetime, two exchanges carried. The context budget is
/// the model's window unless set: a discussion shouldn't lose its conversation for its length. Settings shows them for
/// the keys no file sets.
pub const DEFAULT_IDLE_GAP: ConfigDuration = ConfigDuration::from_millis(30 * 60 * 1000);
pub const DEFAULT_CARRY_OVER_EXCHANGES: u32 = 2;
pub const DEFAULT_CARRY_OVER_CHARS: u32 = 2_000;
pub const DEFAULT_SEARCH_HITS: u32 = 5;
pub const DEFAULT_SEARCH_CHARS: u32 = 400;
pub const DEFAULT_MEMORY_BUDGET: u32 = 1_500;
pub const DEFAULT_WRITE_MODE: WriteMode = WriteMode::SaveExplicit;

/// How a chat's agent runs, by its kind: a rotating chat's settings, a parent chat's, or a thread's (a session at the
/// project's source, which keeps one session and shares its project chat's memory).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Settings {
    Rotating(RotatingSettings),
    Parent(ParentSettings),
    Thread(ThreadSettings),
}

impl Settings {
    pub fn memory(&self) -> &MemorySettings {
        match self {
            Settings::Rotating(settings) => &settings.memory,
            Settings::Parent(settings) => &settings.memory,
            Settings::Thread(settings) => &settings.memory,
        }
    }
}

/// A thread's settings: its project chat's memory settings. No stamps: it's a session, not an endless chat.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreadSettings {
    pub memory: MemorySettings,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RotatingSettings {
    #[serde(serialize_with = "millis")]
    pub idle_gap: Duration,
    pub context_budget: Budget,
    pub carry_over: CarryOver,
    pub timestamps: bool,
    pub history_search: HistorySearch,
    pub memory: MemorySettings,
}

/// How large a rotating chat's session grows before the chat acts on its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Budget {
    /// Past this many tokens a long run's earlier steps are summarized, and a settled session rotates.
    Tokens { tokens: u64 },
    /// The model's context window: pi's own compaction, and no rotation for size.
    Window,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParentSettings {
    pub timestamps: bool,
    pub memory: MemorySettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CarryOver {
    pub exchanges: u32,
    pub message_length: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HistorySearch {
    On { results: u32, result_length: u32 },
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MemorySettings {
    /// In estimated tokens.
    pub budget: u32,
    pub write_mode: WriteMode,
}

impl MemorySettings {
    fn of(memory: &crate::config::tables::chats::Memory) -> Self {
        MemorySettings {
            budget: memory.budget.unwrap_or(DEFAULT_MEMORY_BUDGET),
            write_mode: memory.write_mode.unwrap_or(DEFAULT_WRITE_MODE),
        }
    }
}

fn millis<S: serde::Serializer>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u64(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

/// Why a chat's session started a new pi file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    /// A prompt came after the idle gap.
    IdleGap,
    /// The settled conversation passed the token budget.
    TokenBudget,
    /// The user's Clear Context.
    Clear,
    /// pi's own new conversation (an extension's `new_session`), not the daemon's.
    Pi,
}

impl Rotation {
    /// The reason a rotation at `moment` records.
    pub(super) fn of(moment: &rotation::Moment) -> Self {
        match moment {
            rotation::Moment::Settled { .. } => Rotation::TokenBudget,
            rotation::Moment::BeforePrompt { .. } => Rotation::IdleGap,
            rotation::Moment::Clear => Rotation::Clear,
        }
    }

    /// Its name in the state database.
    pub fn as_str(self) -> &'static str {
        match self {
            Rotation::IdleGap => "idle_gap",
            Rotation::TokenBudget => "token_budget",
            Rotation::Clear => "clear",
            Rotation::Pi => "pi",
        }
    }

    /// The reason a stored name is; none for a name this version doesn't know.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "idle_gap" => Some(Rotation::IdleGap),
            "token_budget" => Some(Rotation::TokenBudget),
            "clear" => Some(Rotation::Clear),
            "pi" => Some(Rotation::Pi),
            _ => None,
        }
    }
}

/// One pi file of a chat's chain, and when it was the chat's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainLink {
    /// Its place in the chain, which its items are numbered by (`session::chat_base`): it never changes, and the next file
    /// takes a later one.
    #[serde(skip)]
    pub place: usize,
    pub file: PathBuf,
    /// Unix milliseconds.
    pub started_at: u64,
    /// Why it started: none for a chat's first file, and for one recorded before reasons were kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Rotation>,
    /// Its newest message's time; none until it has one (pi writes a new session's file only at its first run).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<u64>,
    /// When it stopped being the chat's current file; none for the current one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// Whether its turns are in the archive's index.
    #[serde(skip)]
    pub indexed: bool,
}

/// A chat as the daemon keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    pub id: ChatId,
    pub subject: ChatSubject,
    /// When it was first saved, Unix milliseconds; never changes.
    pub created_at: u64,
    /// The session that runs it; none before its first prompt (and after its session was removed).
    pub session: Option<SessionKey>,
    /// Its pi files, oldest first; the last one is current while it has no `ended_at`.
    pub chain: Vec<ChainLink>,
    pub place: Place,
    /// What a parent's item was found to be when its chat was last started or opened: how the list shows a parent the
    /// relations don't record yet, whose record decides once there is one. None for the Assistant's and a project's chat,
    /// and for a parent's chat saved from its record. Saved apart from the rest (`State::set_chat_parent_kind`).
    pub parent_kind: Option<ParentKind>,
    /// Its own gates: the ones the user set, or it was started with; none while it follows the configured defaults (but
    /// their ship, `Gates::for_parent`). Saved apart from the rest
    /// (`State::set_chat_gates`), so a save of the chain never undoes the user's change.
    pub gates: Option<crate::session::gates::Gates>,
    /// The models its sessions run with: the configured default, or its own, kept across its sessions (a rotation's, a
    /// restart's). Saved apart from the rest (`State::set_chat_models`), as its gates are.
    pub models: models::ChatModels,
}

/// Where a chat is: in the apps' list, or in its project's History (a parent's chat whose worker was deleted: its work
/// is done). Resuming it from History lists it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Listed,
    /// Since then, Unix milliseconds.
    InHistory {
        since: u64,
    },
}

/// What a change of the chat's pi file does to its chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainChange {
    /// The file is the current one already.
    Same,
    /// A first file, or a new one after a current one with no message (dropped: it was never written).
    Started,
    /// The current file was closed (`closed`, which has messages to archive) and the new one started.
    Rotated { closed: ChainLink },
}

impl Chat {
    /// Whether it has been used: it has a session, or a conversation. Listed or opened alone, it hasn't.
    pub fn used(&self) -> bool {
        self.session.is_some() || !self.chain.is_empty()
    }

    /// The current link: the last one, while it isn't closed.
    pub fn current(&self) -> Option<&ChainLink> {
        self.chain.last().filter(|link| link.ended_at.is_none())
    }

    /// The place of the current link; while there's none, the next one's.
    pub fn current_place(&self) -> usize {
        self.current().map_or_else(|| self.next_place(), |link| link.place)
    }

    /// The place the chain's next file takes.
    pub fn next_place(&self) -> usize {
        self.chain.last().map_or(0, |link| link.place + 1)
    }

    /// The link before the current session: the latest closed one with a message, for the next session's carry-over.
    pub fn previous(&self) -> Option<&ChainLink> {
        self.chain
            .iter()
            .rev()
            .find(|link| link.ended_at.is_some() && link.last_message_at.is_some())
    }

    /// The chat's session moved to `file` at `now` (a rotation, or pi's own new conversation): the current link closes
    /// and `file` starts a new one. A current link with no message was never written by pi, so it's dropped. Back on an
    /// earlier file, that link goes on as the last one: it keeps its newest message, and isn't in the archive until it's closed
    /// again.
    pub fn file_changed(&mut self, file: &Path, now: u64) -> ChainChange {
        if self.current().is_some_and(|link| link.file == file) {
            return ChainChange::Same;
        }
        let closed = match self.chain.last_mut() {
            Some(link) if link.ended_at.is_none() => match link.last_message_at {
                Some(_) => {
                    link.ended_at = Some(now);
                    Some(link.clone())
                }
                None => {
                    self.chain.pop();
                    None
                }
            },
            Some(_) | None => None,
        };
        let place = self.next_place();
        let earlier = self.chain.iter().position(|link| link.file == file);
        let earlier = earlier.map(|at| self.chain.remove(at));
        // A file after another is pi's own new conversation until the daemon's rotation says otherwise (`rotated`).
        let (started_at, reason) = match (&closed, &earlier) {
            (Some(_), _) => (now, Some(Rotation::Pi)),
            (None, Some(earlier)) => (earlier.started_at, earlier.reason),
            (None, None) => (now, None),
        };
        self.chain.push(ChainLink {
            place,
            file: file.to_path_buf(),
            started_at,
            reason,
            last_message_at: earlier.and_then(|link| link.last_message_at),
            ended_at: None,
            indexed: false,
        });
        match closed {
            Some(closed) => ChainChange::Rotated { closed },
            None => ChainChange::Started,
        }
    }

    /// The daemon rotated the chat for `reason`, and pi is on `file` now: the link it started records why. Whether it
    /// changed.
    pub fn rotated(&mut self, file: &Path, reason: Rotation) -> bool {
        match self.chain.last_mut() {
            Some(link) if link.file == file && link.reason != Some(reason) => {
                link.reason = Some(reason);
                true
            }
            Some(_) | None => false,
        }
    }

    /// The current session's newest message is from `at`: whether the current link changed. A time from before the link
    /// started is the previous conversation's (pi's identity can report the new file before its view is rebuilt).
    pub fn message_at(&mut self, at: u64) -> bool {
        match self.chain.last_mut() {
            Some(link)
                if link.ended_at.is_none()
                    && at >= link.started_at
                    && link.last_message_at.is_none_or(|last| last < at) =>
            {
                link.last_message_at = Some(at);
                true
            }
            Some(_) | None => false,
        }
    }
}

/// Why a chat request is refused.
#[derive(Debug, Clone, PartialEq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatError {
    #[error("no chat {chat}")]
    Unknown { chat: ChatId },
    /// A scope's chat: only the room for it is there.
    #[error("a scope has no chat yet")]
    NoScopeChat,
    /// A parent whose item the project's relations don't record as an Epic or parent Task.
    #[error("{reference} isn't an Epic or a parent Task this project records")]
    NotAParent { reference: String },
    /// A parent chat keeps one session: it doesn't clear.
    #[error("a parent's chat keeps one session, with pi's own compaction: it doesn't clear")]
    NoRotation,
    /// Gates are a parent's chat's: the Assistant's and a project's chat drive no work of their own.
    #[error("only an Epic's or a parent Task's chat has gates")]
    NoGates,
    /// A part of the default models was changed over a default the chat doesn't follow now.
    #[error("the models changed since they were shown: choose again")]
    DefaultChanged,
    /// The chat's session is running: it rotates only between runs.
    #[error("the chat is working: clear it once it's done")]
    Busy,
    /// A request only a chat's session may send.
    #[error("this session isn't a chat's")]
    NotAChat,
    /// The chat's history search is off in its settings.
    #[error("history search is off for this chat")]
    SearchOff,
    /// A pi file that isn't one of the chat's earlier ones.
    #[error("{} isn't one of this chat's earlier sessions", file.display())]
    NotInChain { file: PathBuf },
    /// A memory change refused; nested, so its own `kind` doesn't collide with this one's on the wire.
    #[error(transparent)]
    Memory {
        #[from]
        error: memory::MemoryError,
    },
    #[error("{message}")]
    Failed { message: String },
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Project `id`, whose source is at `path`.
    pub(crate) fn project(id: u64, path: &str) -> ProjectRef {
        ProjectRef {
            id: ProjectId(id),
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
        }
    }

    fn chat() -> Chat {
        Chat {
            id: 1,
            subject: ChatSubject::App,
            created_at: 0,
            session: None,
            chain: Vec::new(),
            place: Place::Listed,
            parent_kind: None,
            gates: None,
            models: Default::default(),
        }
    }

    #[test]
    fn a_chain_closes_links_with_messages_and_drops_empty_ones() {
        let mut chat = chat();
        assert_eq!(chat.file_changed(Path::new("/a"), 1), ChainChange::Started);
        assert_eq!(chat.file_changed(Path::new("/a"), 2), ChainChange::Same);
        // Never written: a new file replaces it.
        assert_eq!(chat.file_changed(Path::new("/b"), 3), ChainChange::Started);
        assert_eq!(chat.chain.len(), 1);
        assert!(
            !chat.message_at(2),
            "a time from before the link is the previous conversation's"
        );
        assert!(chat.message_at(10));
        assert!(!chat.message_at(9), "an older time changes nothing");
        assert_eq!(chat.previous(), None);
        let ChainChange::Rotated { closed } = chat.file_changed(Path::new("/c"), 20) else {
            panic!("rotated")
        };
        assert_eq!((closed.file.as_path(), closed.ended_at), (Path::new("/b"), Some(20)));
        assert_eq!(chat.previous().map(|l| l.file.as_path()), Some(Path::new("/b")));
        assert_eq!(chat.current().map(|l| l.file.as_path()), Some(Path::new("/c")));
        assert_eq!(chat.current().and_then(|l| l.last_message_at), None);
    }

    /// Back on an earlier file: it's there once, as the last, with its newest message and a place of its own.
    #[test]
    fn an_earlier_file_goes_on_as_the_last_one() {
        let mut chat = chat();
        for (file, at) in [("/a", 1), ("/b", 10)] {
            chat.file_changed(Path::new(file), at);
            chat.message_at(at + 1);
        }
        chat.chain[0].indexed = true;
        let ChainChange::Rotated { closed } = chat.file_changed(Path::new("/a"), 20) else {
            panic!("rotated")
        };
        assert_eq!(closed.file, Path::new("/b"));
        let places: Vec<_> = chat.chain.iter().map(|l| (l.file.to_str().unwrap(), l.place)).collect();
        assert_eq!(places, [("/b", 1), ("/a", 2)]);
        assert_eq!((chat.current_place(), chat.next_place()), (2, 3));
        let back = chat.current().unwrap();
        assert_eq!(
            (back.started_at, back.last_message_at, back.indexed),
            (20, Some(2), false)
        );
        assert_eq!(back.reason, Some(Rotation::Pi));
        // The one before never got a message (Piton stopped between two saves): it goes on as it was.
        chat.file_changed(Path::new("/c"), 30);
        chat.file_changed(Path::new("/a"), 40);
        let places: Vec<_> = chat.chain.iter().map(|l| (l.file.to_str().unwrap(), l.place)).collect();
        assert_eq!(places, [("/b", 1), ("/a", 3)]);
        assert_eq!(chat.current().unwrap().started_at, 20);
        assert!(chat.message_at(41));
    }

    /// A memory refusal keeps both kinds: the chat error's and the memory error's.
    #[test]
    fn a_memory_refusal_serializes_with_its_own_kind_nested() {
        let error = ChatError::from(memory::MemoryError::OverBudget { budget: 10, size: 12 });
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!({"kind": "memory", "error": {"kind": "over_budget", "budget": 10, "size": 12}})
        );
    }

    /// The chat extension asks for `previous` at a session's first prompt, which `chat.send` sends only once the chain
    /// recorded the rotation (`rotate` waits for it). Until then `previous` is the link before the one being closed.
    #[test]
    fn previous_is_the_link_just_closed_only_once_the_rotation_is_recorded() {
        let mut chat = chat();
        chat.file_changed(Path::new("/a"), 1);
        chat.message_at(2);
        chat.file_changed(Path::new("/b"), 3);
        chat.message_at(4);
        // pi started the new session; the daemon hasn't recorded its file yet.
        assert_eq!(chat.previous().map(|l| l.file.as_path()), Some(Path::new("/a")));
        chat.file_changed(Path::new("/c"), 5);
        assert_eq!(chat.previous().map(|l| l.file.as_path()), Some(Path::new("/b")));
        assert_eq!(chat.previous().and_then(|l| l.ended_at), Some(5));
    }

    /// A chat's first file has no reason; a file after another is pi's own until the daemon's rotation names its reason.
    #[test]
    fn a_new_file_records_why_it_started() {
        let mut chat = chat();
        chat.file_changed(Path::new("/a"), 1);
        assert_eq!(chat.current().and_then(|l| l.reason), None, "the first file");
        chat.message_at(2);
        chat.file_changed(Path::new("/b"), 3);
        assert_eq!(chat.current().and_then(|l| l.reason), Some(Rotation::Pi));
        assert!(chat.rotated(Path::new("/b"), Rotation::Clear));
        assert!(
            !chat.rotated(Path::new("/b"), Rotation::Clear),
            "no change the second time"
        );
        assert!(
            !chat.rotated(Path::new("/x"), Rotation::IdleGap),
            "another file isn't this rotation's"
        );
        assert_eq!(chat.current().and_then(|l| l.reason), Some(Rotation::Clear));
        for reason in [Rotation::IdleGap, Rotation::TokenBudget, Rotation::Clear, Rotation::Pi] {
            assert_eq!(Rotation::parse(reason.as_str()), Some(reason));
        }
        assert_eq!(Rotation::parse("later"), None);
    }

    #[test]
    fn subjects_take_their_settings() {
        let parent = ChatSubject::Parent {
            project: project(1, "/p"),
            item: TrackerItem {
                id: crate::relations::TrackerItemId::parse("github:o/r#12").unwrap(),
                reference: Some("#12".into()),
                title: "x".into(),
                url: None,
            },
        };
        let table: ChatsTable =
            toml::from_str("[project]\ncontext_budget = 10\n[assistant]\nhistory_search = { enabled = false }")
                .unwrap();
        let of_project = ChatSubject::Project {
            project: project(1, "/p"),
        };
        match of_project.settings(&table) {
            Settings::Rotating(s) => {
                assert_eq!(s.context_budget, Budget::Tokens { tokens: 10 });
                assert_eq!(s.idle_gap, DEFAULT_IDLE_GAP.get());
                assert_eq!(
                    s.history_search,
                    HistorySearch::On {
                        results: 5,
                        result_length: 400
                    }
                );
            }
            Settings::Parent(_) | Settings::Thread(_) => panic!("a project chat rotates"),
        }
        match ChatSubject::App.settings(&table) {
            Settings::Rotating(s) => {
                assert_eq!(s.history_search, HistorySearch::Off);
                assert_eq!(s.context_budget, Budget::Window, "unset: the model's window");
            }
            Settings::Parent(_) | Settings::Thread(_) => panic!("the Assistant rotates"),
        }
        assert!(matches!(parent.settings(&table), Settings::Parent(_)));
        // A thread takes its project chat's memory settings, and nothing of its rotation.
        let memory: ChatsTable = toml::from_str("[project.memory]\nbudget = 99").unwrap();
        match ChatSubject::thread_settings(&memory) {
            Settings::Thread(s) => assert_eq!(s.memory.budget, 99),
            Settings::Rotating(_) | Settings::Parent(_) => panic!("a thread's settings"),
        }
    }
}
