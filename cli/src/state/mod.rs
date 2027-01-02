//! The host's state database: facts about this host and what happened on it, as opposed to configuration (what the user
//! decides, in files). SQLite, owned by the daemon alone, in its state folder next to the socket
//! (`~/.local/state/piton/piton.db` by default). Holds no preferences.
//!
//! - [`db`]: opening, the schema's migrations, and the backup before migrating. `schema.sql` is version 1.
//! - [`file`]: what is at the database's path, so an earlier Piton's is refused before anything touches it.
//! - [`sessions`]: Piton sessions and their drafts.
//! - [`conversations`]: the pi files sessions work on.
//! - [`relations`]: work relations: tracker items, workflow entities, pull requests, state changes, and sessions'
//!   tracker items.
//! - [`blockers`]: what blocks started workflow entities.
//! - [`projects`]: projects and their folders (sources, workers' clones), with the machine and scope they're in.
//! - [`trust`]: the user's decisions about repositories' grants, and whose local files are.
//! - [`items`]: the user's work: items, their comments, labels, order, and the states they had.
//! - [`attempts`]: the attempts at items: their stages, branches, deliveries, pull requests, and merges.
//! - [`reviews`]: the reviews of attempts: their rounds, and what each reviewer found.
//! - [`subagents`]: the agents that work for a session, such as reviewers.
//! - [`documents`]: the documents of attempts' work folders, with their revisions and conflicts.
//! - [`item_files`]: the newest version of their other files.
//! - [`chats`]: chats, their chains of pi files, and the archive's full-text index.
//! - [`messages`]: messages between agents, kept until pi takes them.
//! - [`merge_queue`]: who's in line to merge into each target.
//! - [`devices`]: the user's devices that take notifications.
//! - [`processes`]: the processes a session's command started that wouldn't end.
//! - [`failed_starts`]: the sessions whose start failed: whether the user was told, or it was retried.
//! - [`unread`]: the sessions where something happened the user hasn't seen.
//! - [`flags`]: the sessions the user flagged.
//! - [`previews`]: what sessions' agents showed the user.
//! - [`preview_comments`]: the user's comments on it.
//! - [`project_apps`]: the project apps that run, and the ones the user always allows on the host.
//! - [`runs`]: what each run of a session's agent and its subagents used.
//! - [`project_moves`]: what changes when the user moved a project to another folder.
//! - [`trackers`]: projects' connections to trackers, the issues known through them, and items' copies there.
//! - [`transfer`]: `piton state export|import`, the read-only check `piton setup` uses, and the read-only reads the
//!   CLI makes without the daemon (trust, workers).
//!
//! Tables are added by the work that needs them: `host` (this host's identity), `trust`, `folder_trust`, `fnox_trust`,
//! `local_file_sightings`, and `local_file_claims` (`crate::trust`), `sessions`, `subagents`, `runs`, `conversations`, `drafts`, `session_flags`, and `failed_starts`
//! (`crate::session`), and the relations `tracker_items`, `workflow_entities`, `workflow_entity_pull_requests`, `state_changes`, `session_tracker_items`,
//! and `workflow_entity_blockers` (`crate::relations`), `machines`, `scopes`, `projects`, and `project_folders` (`crate::project`), `items`, `comments`, `labels`, `item_labels`, `stage_changes`, `attempts`, `merges`, `deliveries`, `pull_requests`, `review_rounds`, `review_reports`, `blockers`, `app_changes`, and `remote_items` (`crate::work`), `documents`, `document_revisions`, `working_copies`, `document_conflicts`, and `item_files` (`crate::work_files`), `trackers` (`crate::tracker::connection`), `sync_conflicts` (`crate::sync`), `chats`, and `chat_archive` (`crate::chat`), `messages`
//! (`crate::messages`), `devices` and `unread_sessions` (`crate::notifications`), `surviving_processes`
//! (`crate::processes`), `previews`, `preview_revisions`, and `preview_comments` (`crate::previews`), and `project_apps` and
//! `project_app_host_answers` (`crate::project_apps`), and `merge_queues` (`crate::merge_queue`).

mod agreements;
mod app_changes;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the next Tasks of #1070")
)]
mod attempts;
mod blockers;
mod chats;
mod conversations;
mod db;
mod devices;
mod documents;
mod failed_starts;
mod file;
mod flags;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the next Tasks of #1070")
)]
mod item_blockers;
mod item_files;
mod items;
mod merge_queue;
mod messages;
mod preview_comments;
mod previews;
mod processes;
mod project_apps;
mod project_moves;
mod projects;
mod relations;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the next Tasks of #1070")
)]
mod reviews;
mod runs;
mod sessions;
mod shown_items;
mod subagents;
mod trackers;
mod transfer;
mod trust;
mod unread;
mod worker_deletions;

use std::path::PathBuf;

#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "reading from and writing to a tracker (#1151, #1152) is the first use"
    )
)]
pub use self::trackers::copies::{Choice, Finishing, OpenQuestion, QuestionId, Settling, Unfinished, UnfinishedKind};
pub use self::{
    app_changes::ChangeKey,
    blockers::WaitedFor,
    chats::Hit,
    db::{FILE, State},
    devices::NotifiedDevice,
    documents::{DocumentError, DocumentRefusal},
    preview_comments::Added,
    project_apps::KeptProjectApp,
    project_moves::{InUse, MovedProject},
    projects::FoundSource,
    relations::StatusPublication,
    runs::RunOf,
    sessions::check_draft,
    shown_items::{FOUND, Showing, Within},
    trackers::Declined,
    transfer::{NamedFiles, check, check_copy, export, import, read_local_file, read_trust, read_workers},
    trust::{Decision, TrustAnswer, TrustKey, TrustRecord, TrustRow},
};

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("{path}: {source}")]
    Sqlite { path: PathBuf, source: rusqlite::Error },
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error(
        "{path} has schema version {found}, newer than this piton understands ({supported}); update piton, or move the file aside to start over"
    )]
    Newer { path: PathBuf, found: i64, supported: i64 },
    #[error(
        "{path} looks like an earlier Piton's database, which this one doesn't open or change: the one-time conversion has to make a new database from it first. If it isn't Piton's, move it aside"
    )]
    BeforeConversion { path: PathBuf },
    #[error(
        "{path}-wal has the last changes of a database that was moved away; move it to where that one is now, so they aren't lost"
    )]
    Remains { path: PathBuf },
    #[error("{path} isn't a Piton state database")]
    NotAState { path: PathBuf },
    #[error("{path} already holds state ({tables}); import over it with --force, which replaces it")]
    HasState { path: PathBuf, tables: String },
    #[error("{path} exists; choose another file")]
    Exists { path: PathBuf },
    #[error("{path} doesn't exist: this host has no state yet")]
    Missing { path: PathBuf },
    #[error("{path} is damaged: {reason}")]
    Damaged { path: PathBuf, reason: String },
    #[error("{path}: {reason}")]
    Encoding { path: PathBuf, reason: String },
    /// A pi file is in one chat's chain at most.
    #[error("{} is another chat's conversation already", file.display())]
    AnotherChats { file: PathBuf },
}

fn sqlite(path: &std::path::Path, source: rusqlite::Error) -> StateError {
    StateError::Sqlite {
        path: path.to_path_buf(),
        source,
    }
}

fn io(path: &std::path::Path, source: std::io::Error) -> StateError {
    StateError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn not_a_state(path: &std::path::Path) -> StateError {
    StateError::NotAState {
        path: path.to_path_buf(),
    }
}

fn before_conversion(path: &std::path::Path) -> StateError {
    StateError::BeforeConversion {
        path: path.to_path_buf(),
    }
}

fn remains(path: &std::path::Path) -> StateError {
    StateError::Remains {
        path: path.to_path_buf(),
    }
}

pub fn set_owner_only(path: &std::path::Path) -> Result<(), StateError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|source| io(path, source))
}
