//! Projects for the apps' creation route: where sessions start (favorites and recent projects), a project's workers, and
//! its history of stopped sessions, recorded or found in pi's session files. See "Projects" in docs/design.md.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Daemon, route::RouteError};
use crate::{
    project::identity::{FolderId, ProjectId, ProjectRef},
    session::{self, Lifecycle, Placement, SessionKey, WorkerPlacement, flag::ShownFlag, lock},
};

/// How many recent projects the apps get.
pub const RECENT_LIMIT: usize = 10;
/// How many stopped sessions a history page holds by default.
pub const PROJECT_HISTORY_PAGE: usize = 20;

/// A project the apps offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectEntry {
    pub path: PathBuf,
    pub name: String,
    #[serde(flatten)]
    pub state: ProjectState,
}

/// Whether sessions can start in a project now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProjectState {
    Available,
    Unavailable { reason: String },
}

/// The projects the apps offer first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Projects {
    pub favorites: Vec<ProjectEntry>,
    pub recent: Vec<ProjectEntry>,
}

/// One entry of a project's history: a stopped session by its key, an archived one (its worker was deleted), a pi file
/// no record has, or a parent's chat whose worker was deleted (its whole conversation, restored or deleted by its id).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectHistoryEntry {
    Session {
        key: SessionKey,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        checkout: session::ListedCheckout,
        updated_at: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        flag: Option<ShownFlag>,
    },
    /// Not resumable: its worker is gone.
    Archived {
        key: SessionKey,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        worker: String,
        updated_at: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        flag: Option<ShownFlag>,
    },
    File {
        file: PathBuf,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        checkout: session::ListedCheckout,
        updated_at: u64,
    },
    /// `updated_at`: when it moved to History.
    Chat {
        chat: crate::chat::ChatId,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<crate::relations::ParentKind>,
        updated_at: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        flag: Option<ShownFlag>,
    },
}

impl ProjectHistoryEntry {
    fn updated_at(&self) -> u64 {
        match self {
            ProjectHistoryEntry::Session { updated_at, .. }
            | ProjectHistoryEntry::Archived { updated_at, .. }
            | ProjectHistoryEntry::File { updated_at, .. }
            | ProjectHistoryEntry::Chat { updated_at, .. } => *updated_at,
        }
    }
}

/// A page of a project's history, newest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectHistory {
    pub sessions: Vec<ProjectHistoryEntry>,
    pub has_more: bool,
}

/// A project chosen for a new session: its trust question first, else what the flow does next.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProjectOpen {
    TrustNeeded { needed: crate::trust::TrustNeeded },
    Ready { project: OpenedProject },
}

/// What the new-session flow needs to know about a chosen project, decided under the trust the user gave.
#[derive(Debug, Clone, Serialize)]
pub struct OpenedProject {
    pub defaults: super::defaults::SessionDefaults,
    #[serde(flatten)]
    pub project: ProjectRef,
    pub workflows: WorkflowsState,
    pub tracker: TrackerState,
    /// Piton has never worked in it: no session was ever created there and its chat never had a message (a favorite's
    /// chat is saved before it's used). The apps open its chat instead of a new session's prompt.
    pub first_open: bool,
}

/// Whether the project uses workflows: off, on but not set up for it (no `.piton/` configuration in its source
/// checkout: a candidate for project setup), or ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowsState {
    Off,
    NotSetUp,
    Ready,
}

/// Whether the project has work to pick: a tracker, or a GitHub forge with incoming pull requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackerState {
    None,
    Available,
}

/// A project's worker, for the sheet's checkout choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectWorker {
    pub id: FolderId,
    pub name: String,
    pub path: PathBuf,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    pub base: crate::project::Base,
}

impl Daemon {
    /// The project whose source checkout is at `source`, as the apps get it. None for the Assistant's folder, and when it
    /// can't be read, which is logged.
    pub(super) fn project_ref(&self, source: &Path) -> Option<ProjectRef> {
        lock(&self.state).project_at(source).unwrap_or_else(|e| {
            crate::log!("projects: can't read the one at {}: {e}", source.display());
            None
        })
    }

    /// Where the project the apps name by its number has its source. Whether they may use it is checked where it's used,
    /// by its path (the roots). Refused when another project's checkout is there now: the caller would get that one's.
    pub fn project_source(&self, project: ProjectId) -> Result<PathBuf, RouteError> {
        let found = lock(&self.state).project(project)?.ok_or_else(|| RouteError::Project {
            message: format!("no project {project}"),
        })?;
        still_source(&found.path)?;
        Ok(found.path)
    }

    /// A project chosen for a new session (under the roots): its trust question, or its workflows and tracker.
    pub async fn open_project(&self, project: &Path) -> Result<ProjectOpen, RouteError> {
        let (source, _) = self.project_of(project, super::Caller::Apps)?;
        let workspace =
            crate::launch::resolve_workspace(&source).map_err(|e| RouteError::Project { message: e.to_string() })?;
        let trust = self
            .trust_state(&workspace)
            .map_err(|e| RouteError::Project { message: e.to_string() })?;
        if let crate::trust::TrustState::Needed {
            grants,
            resources,
            added,
            ..
        } = &trust
        {
            return Ok(ProjectOpen::TrustNeeded {
                needed: crate::trust::TrustNeeded {
                    source: source.clone(),
                    grants: grants.clone(),
                    resources: resources.clone(),
                    added: added.clone(),
                },
            });
        }
        let resolved = crate::config::resolve(
            &workspace,
            &self.config().paths,
            crate::config::SessionRuntime::Host,
            &trust.filter(),
        )
        .map_err(|e| RouteError::Project { message: e.to_string() })?;
        let defaults = super::defaults::SessionDefaults::resolve(&resolved)?;
        let set_up = source.join(crate::config::PITON_DIR).is_dir();
        let workflows = match (resolved.workflows, set_up) {
            (Ok(crate::config::Workflows::Off { .. }), _) => WorkflowsState::Off,
            (Ok(crate::config::Workflows::On { .. }), false) => WorkflowsState::NotSetUp,
            (Ok(crate::config::Workflows::On { .. }), true) => WorkflowsState::Ready,
            (Err(e), _) => return Err(RouteError::Project { message: e.to_string() }),
        };
        let role_on = |on: bool| match on {
            true => TrackerState::Available,
            false => TrackerState::None,
        };
        let tracker = match workflows {
            WorkflowsState::Off => TrackerState::None,
            WorkflowsState::NotSetUp | WorkflowsState::Ready => role_on(
                matches!(resolved.tracker, Ok(crate::config::Role::On { .. }))
                    || matches!(resolved.forge, Ok(crate::config::Role::On { .. })),
            ),
        };
        let (project, first_open) = {
            let state = lock(&self.state);
            let project = state.project_here(&source)?.ok_or_else(|| RouteError::Project {
                message: format!("{} is the Assistant's folder, not a project", source.display()),
            })?;
            let first_open = !state.project_used(&source)?
                && !state.chat_used(&crate::chat::ChatScope::Project {
                    project: source.clone(),
                })?;
            (project, first_open)
        };
        Ok(ProjectOpen::Ready {
            project: OpenedProject {
                defaults,
                project,
                workflows,
                tracker,
                first_open,
            },
        })
    }

    /// Favorites, by name, and the most recently used projects, each with whether sessions can start there.
    pub fn projects(&self) -> Result<Projects, RouteError> {
        let config = self.config();
        let roots = crate::apps::workspace_roots(&config.roots);
        let entry = |path: PathBuf| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let state = match crate::apps::check_workspace(&roots, &path) {
                Ok(_) => ProjectState::Available,
                Err(e) => ProjectState::Unavailable { reason: e.to_string() },
            };
            ProjectEntry { path, name, state }
        };
        let mut favorites: Vec<PathBuf> = config
            .favorites
            .iter()
            .map(|f| crate::config::expand_home(f, &config.paths.home))
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .collect();
        favorites.sort_by_key(|p| crate::apps::folder_by_name(p));
        let favorites = favorites.into_iter().map(entry).collect();
        let recent = lock(&self.state)
            .recent_projects(RECENT_LIMIT)?
            .into_iter()
            .map(|p| entry(p.path))
            .collect();
        Ok(Projects { favorites, recent })
    }

    /// Adds `project` to the host file's `projects.favorites` (last) or removes it, then rereads the files. The path is checked
    /// against the roots like every project the apps name, and written from the home folder (`~/…`) when it's under
    /// it. An entry is the project when it expands to it, so a hand-written spelling (`$HOME/…`, a symlink) is
    /// removed too. Adding a favorite twice, or removing one that isn't, changes nothing.
    pub fn set_favorite(self: &std::sync::Arc<Self>, project: &Path, favorite: bool) -> Result<(), RouteError> {
        let config = self.config();
        let roots = crate::apps::workspace_roots(&config.roots);
        let project = crate::apps::check_workspace(&roots, project)
            .map_err(|e| RouteError::Project { message: e.to_string() })?;
        let home = &config.paths.home;
        let canonical = |entry: &str| {
            let path = crate::config::expand_home(entry, home);
            std::fs::canonicalize(&path).unwrap_or(path)
        };
        let target = canonical(&project.to_string_lossy());
        let project_error = |e: &dyn std::fmt::Display| RouteError::Project { message: e.to_string() };
        // Read, write, and reread under the settings lock: another write from the apps can't land in between.
        let mut snapshot = lock(&self.app_settings);
        let current = crate::config::host(&config.paths)
            .map_err(|e| project_error(&e))?
            .projects
            .favorites
            .unwrap_or_default();
        let listed = current.iter().any(|entry| canonical(entry) == target);
        let next: Vec<String> = match (favorite, listed) {
            (true, true) | (false, false) => return Ok(()),
            (true, false) => current.into_iter().chain([home_relative(&project, home)]).collect(),
            (false, true) => current.into_iter().filter(|entry| canonical(entry) != target).collect(),
        };
        let change = crate::config::KeyChange {
            key: crate::config::KeyPath::parse("projects.favorites").map_err(|e| project_error(&e))?,
            value: Some(serde_json::json!(next)),
        };
        crate::config::set_global(
            &config.paths,
            crate::config::Scope::Host,
            &change,
            crate::config::Placement::Current,
        )
        .map_err(|e| project_error(&e))?;
        crate::log!(
            "config: {} {} favorites from the apps",
            project.display(),
            if favorite { "added to" } else { "removed from" }
        );
        self.reload_locked(&mut snapshot);
        Ok(())
    }

    /// `project`'s workers.
    pub async fn project_workers(
        self: &std::sync::Arc<Self>,
        project: &Path,
    ) -> Result<Vec<ProjectWorker>, RouteError> {
        let roots = crate::apps::workspace_roots(&self.config().roots);
        let project = crate::apps::check_workspace(&roots, project)
            .map_err(|e| RouteError::Project { message: e.to_string() })?;
        let mut workers = self
            .list_workers(project)
            .await
            .map_err(|refusal| RouteError::Project {
                message: refusal.to_string(),
            })?;
        // No new session goes where one is being deleted.
        workers.retain(|entry| !self.deleting(&entry.worker.path));
        let state = lock(&self.state);
        workers
            .into_iter()
            .filter_map(|entry| {
                let worker = entry.worker;
                let name = worker.path.file_name()?.to_string_lossy().into_owned();
                let id = state.clone_folder(&worker.source, &worker.path);
                Some(id.map_err(RouteError::from).map(|id| ProjectWorker {
                    id,
                    name,
                    path: worker.path,
                    label: worker.label,
                    item_id: worker.item_id,
                    base: worker.base,
                }))
            })
            .collect()
    }

    /// `project`'s stopped sessions, newest first, older than `before` (Unix ms; the last page's oldest) when given: its
    /// stopped and archived records, and pi's files in its checkouts that no record has and no live pi holds. A cursor, not an offset:
    /// a session that stops while pages load doesn't shift the next page.
    pub async fn project_history(
        &self,
        project: &Path,
        before: Option<u64>,
        limit: usize,
    ) -> Result<ProjectHistory, RouteError> {
        let roots = crate::apps::workspace_roots(&self.config().roots);
        let checked = crate::apps::check_workspace(&roots, project)
            .map_err(|e| RouteError::Project { message: e.to_string() })?;
        let workspace =
            crate::launch::resolve_workspace(&checked).map_err(|e| RouteError::Project { message: e.to_string() })?;
        let source = workspace.source().to_path_buf();
        // A chat's sessions and every file of its chain are the chat's, never the project's History.
        let records: Vec<session::Record> = self
            .records
            .standalone()
            .into_iter()
            .filter(|r| r.project == source)
            .collect();
        let mut recorded: std::collections::HashSet<PathBuf> =
            records.iter().filter_map(|r| r.placement.file().cloned()).collect();
        recorded.extend(self.chat_files());
        let live: std::collections::HashSet<String> = lock(&self.sessions)
            .values()
            .filter_map(|s| s.snapshot().file)
            .collect();
        let older = |at: u64| before.is_none_or(|before| at < before);
        let flags = self.shown_flags();
        let mut entries: Vec<ProjectHistoryEntry> = records
            .iter()
            .filter(|r| older(r.updated_at))
            .filter_map(|r| match &r.placement {
                Placement::Source {
                    lifecycle: Lifecycle::Stopped { .. },
                } => Some(ProjectHistoryEntry::Session {
                    key: r.key,
                    title: r.title.clone(),
                    checkout: session::ListedCheckout::Source,
                    updated_at: r.updated_at,
                    flag: flags.get(&r.key).cloned(),
                }),
                Placement::Worker {
                    worker:
                        WorkerPlacement::Active {
                            name,
                            lifecycle: Lifecycle::Stopped { .. },
                        },
                } => Some(ProjectHistoryEntry::Session {
                    key: r.key,
                    title: r.title.clone(),
                    checkout: session::ListedCheckout::Worker { name: name.clone() },
                    updated_at: r.updated_at,
                    flag: flags.get(&r.key).cloned(),
                }),
                Placement::Worker {
                    worker: WorkerPlacement::Archived { name, .. },
                } => Some(ProjectHistoryEntry::Archived {
                    key: r.key,
                    title: r.title.clone(),
                    worker: name.clone(),
                    updated_at: r.updated_at,
                    flag: flags.get(&r.key).cloned(),
                }),
                Placement::Source { .. } | Placement::Worker { .. } => None,
            })
            .collect();
        // pi's files: read in the project's sandbox-free view (the daemon's own environment, as the user's pi sees it).
        let trusted = self.trust_state(&workspace).map(|t| t.pi_trusts()).unwrap_or(false);
        let env = self.base_env.clone();
        let home = self.config().paths.home.clone();
        let checkouts = self.checkouts_of(&source);
        let files = tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            for (checkout, path) in checkouts {
                let (folder, shared) = crate::pi::sessions::folder(&path, &env, &home, trusted);
                for (file, modified) in crate::pi::sessions::files(&folder) {
                    found.push((checkout.clone(), path.clone(), shared, file, modified));
                }
            }
            found
        })
        .await
        .unwrap_or_default();
        // Only the files a page can show are read: newest first, skipping recorded and live ones. The page and one more
        // (for `has_more`) never need more files than that.
        let mut files: Vec<_> = files
            .into_iter()
            .filter(|(_, _, _, file, modified)| {
                older(*modified) && !recorded.contains(file) && !live.contains(&file.to_string_lossy().into_owned())
            })
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.4));
        let wanted = limit + 1;
        let mut summaries = Vec::new();
        for (checkout, path, shared, file, modified) in files {
            if summaries.len() >= wanted {
                break;
            }
            let Some(summary) = crate::pi::sessions::summarize(&file, modified) else {
                continue;
            };
            // A shared folder holds other workspaces' sessions too; an empty pi's file isn't a conversation.
            if (shared && summary.cwd != path) || !summary.has_messages {
                continue;
            }
            summaries.push(ProjectHistoryEntry::File {
                title: summary.title(),
                file,
                checkout,
                updated_at: modified,
            });
        }
        entries.extend(summaries);
        entries.extend(
            self.retired_chats(&source)
                .into_iter()
                .filter(|e| older(e.updated_at())),
        );
        entries.sort_by_key(|e| std::cmp::Reverse(e.updated_at()));
        let has_more = entries.len() > limit;
        let sessions = entries.into_iter().take(limit).collect();
        Ok(ProjectHistory { sessions, has_more })
    }

    /// The project's source checkout and every existing worker, each with how the list names it.
    pub(super) fn checkouts_of(&self, source: &Path) -> Vec<(session::ListedCheckout, PathBuf)> {
        let mut checkouts = vec![(session::ListedCheckout::Source, source.to_path_buf())];
        if let Ok(workers) = self.source_workers(source) {
            for worker in workers {
                if let Some(name) = worker.path.file_name() {
                    checkouts.push((
                        session::ListedCheckout::Worker {
                            name: name.to_string_lossy().into_owned(),
                        },
                        worker.path,
                    ));
                }
            }
        }
        checkouts
    }
}

/// Checks that what's at `source`, where a project's source was, is no checkout of another project's now. A folder that's
/// gone or can't be read passes: whoever uses it says so. The path may be written through a link above the folder
/// (`/var` on macOS), but a link in the folder's own place is another folder.
pub(super) fn still_source(source: &Path) -> Result<(), RouteError> {
    let place = match (source.parent().map(std::fs::canonicalize), source.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        (Some(Ok(_) | Err(_)) | None, _) => source.to_path_buf(),
    };
    match crate::launch::resolve_workspace(source) {
        Ok(workspace) if workspace.source() != place => Err(RouteError::Project {
            message: format!(
                "{} is a checkout of {} now",
                source.display(),
                workspace.source().display()
            ),
        }),
        Ok(_) | Err(_) => Ok(()),
    }
}

/// `path` from the home folder (`~/…`) when it's under it, as a person writes it in the config; else as it is.
fn home_relative(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        Ok(_) | Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_the_folder_at_its_place_however_its_parent_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        let repository = |name: &str| {
            let path = real.join(name);
            std::fs::create_dir_all(&path).unwrap();
            let made = std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&path)
                .status();
            assert!(made.unwrap().success());
            path
        };
        let (app, _) = (repository("app"), repository("other"));
        assert!(still_source(&app).is_ok());
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(still_source(&link.join("app")).is_ok(), "the same folder");
        std::fs::rename(&app, real.join("moved")).unwrap();
        assert!(still_source(&app).is_ok(), "gone: whoever uses it says so");
        std::os::unix::fs::symlink(real.join("other"), &app).unwrap();
        assert!(still_source(&app).is_err(), "another one's in its place");
    }

    #[test]
    fn favorites_are_written_from_home() {
        let home = Path::new("/Users/me");
        assert_eq!(
            home_relative(Path::new("/Users/me/Projects/app"), home),
            "~/Projects/app"
        );
        assert_eq!(home_relative(Path::new("/opt/app"), home), "/opt/app");
        assert_eq!(home_relative(Path::new("/Users/me"), home), "/Users/me");
    }
}
