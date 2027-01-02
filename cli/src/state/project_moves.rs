//! What changes when the user moved a project to another folder (`crate::project::relocation`), in one transaction: the
//! paths of its rows, and everything else that's kept by path. The project keeps its number, so what names it or its
//! folders by number comes along by itself. No answer does: its own about trust end, and so do earlier ones for the new
//! place.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};

use super::{
    StateError, TrustRow,
    db::State,
    projects::{FoundSource, HOST, folder_name, matching, source_rows, vacate},
};
use crate::{
    chat::ChatSubject,
    project::{
        identity::ProjectId,
        relocation::{KeptClone, Relocation},
        repository::{Repository, RepositoryId},
    },
    session::{DraftTarget, SessionKey},
};

/// A project whose repository was found at its new place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedProject {
    pub found: FoundSource,
    pub project: ProjectId,
}

/// What another project has at the new place, which would be lost or mixed up with the moved one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InUse {
    #[error("it has sessions. Delete them first, the stopped ones in its History too")]
    Sessions,
    #[error("its chat has messages. Delete that conversation first")]
    Chats,
    #[error("it has work items")]
    Items,
    #[error("it has workers that were made there. Delete them first")]
    Workers,
    #[error("it has records of workflows")]
    Workflows,
    #[error("it has a prompt that wasn't sent. Send or clear it first")]
    Unsent,
}

impl State {
    /// The project that was at `from` and whose repository is `there` now: the same one, or, moved to another disk, where
    /// the file system can't tell it, one whose `HEAD` log has the entry that was kept.
    pub fn project_moved(&self, from: &Path, there: &Repository) -> Result<Option<MovedProject>, StateError> {
        let rows = self.sql(source_rows(self.conn(), from))?;
        let logged = || rows.iter().find(|row| row.has_log_of(there));
        Ok(matching(&rows, there).or_else(logged).and_then(|row| {
            let project = row.found.project?;
            Some(MovedProject {
                found: row.found,
                project,
            })
        }))
    }

    /// `project`'s clones that aren't deleted.
    pub fn kept_clones(&self, project: ProjectId) -> Result<Vec<KeptClone>, StateError> {
        let rows: Vec<(String, Option<String>)> = self.sql(
            self.conn()
                .prepare(&format!(
                    "SELECT path, repository FROM project_folders WHERE project = ?1 \
                     AND machine = {HOST} AND kind = 'clone' AND state IN ('present', 'deleting') ORDER BY path"
                ))
                .and_then(|mut statement| {
                    statement
                        .query_map([project.0 as i64], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .collect()
                }),
        )?;
        let clones = rows.into_iter().map(|(path, made)| KeptClone {
            path: path.into(),
            made: made.map(RepositoryId),
        });
        Ok(clones.collect())
    }

    /// Every session of `project`, the archived ones and its chats' too.
    pub fn sessions_in_project(&self, project: ProjectId) -> Result<Vec<SessionKey>, StateError> {
        let keys = self
            .conn()
            .prepare("SELECT id FROM sessions WHERE project = ?1 ORDER BY id")
            .and_then(|mut statement| {
                statement
                    .query_map([project.0 as i64], |row| {
                        row.get::<_, i64>(0).map(|key| key as SessionKey)
                    })?
                    .collect()
            });
        self.sql(keys)
    }

    /// Whether an app of `project`'s runs, or is still to be ended after the daemon was killed.
    pub fn project_runs_apps(&self, project: ProjectId) -> Result<bool, StateError> {
        self.exists(
            "project_apps a JOIN project_folders f ON f.id = a.folder WHERE f.project = ?1",
            project,
        )
    }

    /// Whether the deletion of a worker of `project`'s isn't over, or failed.
    pub fn project_deletes_workers(&self, project: ProjectId) -> Result<bool, StateError> {
        self.exists(
            "clone_deletions d JOIN project_folders f ON f.id = d.folder WHERE f.project = ?1",
            project,
        )
    }

    fn exists(&self, rows: &str, project: ProjectId) -> Result<bool, StateError> {
        self.sql(self.conn().query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM {rows})"),
            [project.0 as i64],
            |row| row.get(0),
        ))
    }

    /// What keeps `moved` from being at `relocation`'s new place, where its repository `there` is: what the project has that
    /// the same repository was taken for when it was opened there.
    pub fn place_in_use(
        &self,
        moved: &MovedProject,
        relocation: &Relocation,
        there: &Repository,
    ) -> Result<Option<InUse>, StateError> {
        for opened in self.opened_there(moved, relocation.to(), there)? {
            if self.exists("sessions WHERE project = ?1", opened)? {
                return Ok(Some(InUse::Sessions));
            }
            if self.exists("items WHERE project = ?1", opened)? {
                return Ok(Some(InUse::Items));
            }
            // One without a base is only listed: the project's own, when a move was cut off.
            let made =
                "project_folders WHERE project = ?1 AND kind = 'clone' AND base IS NOT NULL AND state <> 'deleted'";
            if self.exists(made, opened)? {
                return Ok(Some(InUse::Workers));
            }
            let its = |target: &DraftTarget| match target {
                DraftTarget::NewSession { project, .. } => project.id == opened,
                DraftTarget::Session { .. } => false,
            };
            if self
                .drafts()?
                .iter()
                .any(|draft| !draft.is_empty() && its(&draft.target))
            {
                return Ok(Some(InUse::Unsent));
            }
            let used = self.chats()?.into_iter().any(|chat| match chat.subject {
                ChatSubject::Project { project } => project.id == opened && !chat.chain.is_empty(),
                ChatSubject::Parent { project, .. } => project.id == opened,
                ChatSubject::App | ChatSubject::Scope { .. } => false,
            });
            if used {
                return Ok(Some(InUse::Chats));
            }
        }
        let records = self.conn().query_row(
            "SELECT 1 FROM workflow_entities WHERE source = ?1",
            params![relocation.to().to_string_lossy()],
            |_| Ok(InUse::Workflows),
        );
        self.sql(records.optional())
    }

    /// The pi files that are kept for `project`'s sessions and chats, those they left and the archived ones' too.
    pub fn project_conversations(&self, project: ProjectId) -> Result<Vec<PathBuf>, StateError> {
        let files = self
            .conn()
            .prepare(&format!(
                "SELECT path FROM conversations WHERE machine = {HOST} AND (session IN (SELECT id FROM sessions WHERE project = ?1) \
                 OR id IN (SELECT conversation FROM sessions WHERE project = ?1) \
                 OR chat IN (SELECT id FROM chats WHERE project = ?1)) ORDER BY path"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map([project.0 as i64], |row| row.get::<_, String>(0).map(PathBuf::from))?
                    .collect()
            });
        self.sql(files)
    }

    /// Every pi file that's kept for a session or a chat.
    pub fn conversation_files(&self) -> Result<HashSet<PathBuf>, StateError> {
        let files = self
            .conn()
            .prepare(&format!("SELECT path FROM conversations WHERE machine = {HOST}"))
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
                    .collect()
            });
        self.sql(files)
    }

    /// The projects `there` was taken for when it was opened at its new place, `to`: one, unless it was away in between.
    fn opened_there(&self, moved: &MovedProject, to: &Path, there: &Repository) -> Result<Vec<ProjectId>, StateError> {
        let rows = self.sql(source_rows(self.conn(), to))?;
        let its = rows.iter().filter(|row| row.is(there));
        let mut projects: Vec<ProjectId> = its.filter_map(|row| row.found.project).collect();
        projects.retain(|project| *project != moved.project);
        projects.sort_unstable();
        projects.dedup();
        Ok(projects)
    }

    /// Moves the project, whole or not at all. `conversations` are pi's files that go along, each with its
    /// new place. To be asked
    /// with nothing of the project running, and after [`State::place_in_use`].
    pub fn move_project(
        &self,
        moved: &MovedProject,
        relocation: &Relocation,
        there: &Repository,
        conversations: &[(PathBuf, PathBuf)],
    ) -> Result<(), StateError> {
        let (from, to) = (relocation.from(), relocation.to());
        self.whole(|| {
            for opened in self.opened_there(moved, to, there)? {
                self.drop_empty_project(opened)?;
            }
            self.reset_trust(TrustRow::Source(moved.found))?;
            self.move_folders(moved, relocation, there)?;
            self.sql(self.conn().execute(
                "UPDATE projects SET name = ?2 WHERE id = ?1 AND name = ?3",
                params![moved.project.0 as i64, folder_name(to), folder_name(from)],
            ))?;
            self.sql(self.conn().execute(
                "UPDATE workflow_entities SET source = ?2 WHERE source = ?1",
                params![from.to_string_lossy(), to.to_string_lossy()],
            ))?;
            for target in self.merge_targets()? {
                let mut queue = self.merge_queue(&target)?;
                if queue.source_moved(from, to) {
                    self.put_merge_queue(&target, &queue)?;
                }
            }
            self.move_local_files(relocation)?;
            for (file, copy) in conversations {
                self.sql(self.conn().execute(
                    &format!("UPDATE conversations SET path = ?2 WHERE machine = {HOST} AND path = ?1"),
                    params![file.to_string_lossy(), copy.to_string_lossy()],
                ))?;
            }
            Ok(())
        })
    }

    /// The rows of the project's source and clones, the deleted ones too: a session that ran in one is read by its path.
    fn move_folders(
        &self,
        moved: &MovedProject,
        relocation: &Relocation,
        there: &Repository,
    ) -> Result<(), StateError> {
        let now = crate::session::now_ms() as i64;
        let (folder, project) = (moved.found.folder.0 as i64, moved.project.0 as i64);
        let rows: Vec<(i64, String)> = self.sql(
            self.conn()
                .prepare(&format!(
                    "SELECT id, path FROM project_folders WHERE project = ?1 AND machine = {HOST} AND path IS NOT NULL"
                ))
                .and_then(|mut statement| {
                    statement
                        .query_map([project], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .collect()
                }),
        )?;
        self.together(|conn| {
            for (id, path) in rows {
                let Some(now_at) = relocation.of(Path::new(&path)) else {
                    continue;
                };
                // Another folder's row that says it's there: nothing of it is any more.
                conn.execute(
                    &format!(
                        "UPDATE project_folders SET state = 'deleted', deleted_at = ?3 WHERE machine = {HOST} AND path = ?1 \
                         AND project IS NOT ?2 AND state NOT IN ('deleted', 'unplaced')"
                    ),
                    params![now_at.to_string_lossy(), project, now],
                )?;
                conn.execute(
                    "UPDATE project_folders SET path = ?2 WHERE id = ?1",
                    params![id, now_at.to_string_lossy()],
                )?;
            }
            vacate(conn, relocation.to(), now)?;
            conn.execute(
                &format!(
                    "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 WHERE project = ?1 AND machine = {HOST} \
                     AND kind = 'source' AND state = 'present'"
                ),
                params![project, now],
            )?;
            conn.execute(
                "UPDATE project_folders SET state = 'present', deleted_at = NULL, name = ?2, repository = ?3, \
                 mark = ifnull(?4, mark) WHERE id = ?1",
                params![
                    folder,
                    folder_name(relocation.to()),
                    there.id().0,
                    there.mark().map(|mark| mark.0)
                ],
            )?;
            // The answers about fnox's files are for the repository at its place, as the project's are.
            conn.execute(
                "DELETE FROM fnox_trust WHERE folder IN (SELECT id FROM project_folders WHERE project = ?1)",
                params![project],
            )
            .map(drop)
        })
    }

    /// A local file that was seen in Git is one at the new place too; the old place keeps what was seen there. That a file is
    /// the user's own is an answer: it ends at both.
    fn move_local_files(&self, relocation: &Relocation) -> Result<(), StateError> {
        let paths = |table: &str| -> Result<Vec<PathBuf>, StateError> {
            let rows = self
                .conn()
                .prepare(&format!("SELECT path FROM {table}"))
                .and_then(|mut statement| {
                    statement
                        .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
                        .collect()
                });
            self.sql(rows)
        };
        for file in paths("local_file_sightings")? {
            if let Some(now_at) = relocation.of(&file) {
                self.sql(self.conn().execute(
                    "INSERT OR IGNORE INTO local_file_sightings (path, seen_at) SELECT ?2, seen_at \
                     FROM local_file_sightings WHERE path = ?1",
                    params![file.to_string_lossy(), now_at.to_string_lossy()],
                ))?;
            }
        }
        for file in paths("local_file_claims")? {
            if relocation.of(&file).is_some() || file.starts_with(relocation.to()) {
                self.sql(self.conn().execute(
                    "DELETE FROM local_file_claims WHERE path = ?1",
                    params![file.to_string_lossy()],
                ))?;
            }
        }
        Ok(())
    }

    /// Forgets a project that was only opened, with the user's answers about it. Anything else of its keeps it: the
    /// references refuse, and nothing is changed.
    fn drop_empty_project(&self, project: ProjectId) -> Result<(), StateError> {
        for chat in self.chats()? {
            if chat.subject.project().is_some_and(|its| its.id == project) {
                self.delete_chat(chat.id)?;
            }
        }
        for rows in [
            "trust WHERE project = ?1",
            "project_app_host_answers WHERE project = ?1",
            "agreements WHERE project = ?1",
            "trackers WHERE project = ?1",
            "project_folders WHERE project = ?1",
            "projects WHERE id = ?1",
        ] {
            self.sql(self.conn().execute(&format!("DELETE FROM {rows}"), [project.0 as i64]))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        merge_queue::{AskedBy, Queue, Shipping, Target},
        messages::Recipient,
        project::{Base, WorkerInfo, place::tests::Disk},
        session::{Lifecycle, Placement, Record, WorkerPlacement},
        state::{Decision, TrustAnswer, TrustKey, TrustRecord},
    };

    struct Moved {
        disk: Disk,
        state: State,
        from: PathBuf,
        to: PathBuf,
        project: ProjectId,
    }

    impl Moved {
        /// A project with a commit and a worker, known to Piton, and then moved.
        fn new() -> Self {
            let disk = Disk::new();
            let state = State::open(&disk.root.join("piton.db")).unwrap();
            let from = disk.repository("old/app");
            disk.commit(&from, "one");
            let found = state.source_found(&Repository::at(&from).unwrap()).unwrap();
            let project = found.project.unwrap();
            let fix = disk.worker(&from, "fix");
            let worker = WorkerInfo {
                path: fix.clone(),
                source: from.clone(),
                label: "fix".into(),
                item_id: None,
                base: Base::Recorded { branch: "main".into() },
            };
            state
                .worker_made(project, &worker, &Repository::at(&fix).unwrap(), 1)
                .unwrap();
            for (key, placement) in [
                (
                    1,
                    Placement::Source {
                        lifecycle: stopped("/s/1.jsonl"),
                    },
                ),
                (
                    2,
                    Placement::Worker {
                        worker: WorkerPlacement::Active {
                            name: "fix".into(),
                            lifecycle: stopped("/s/2.jsonl"),
                        },
                    },
                ),
            ] {
                let record = Record {
                    project: from.clone(),
                    ..crate::state::sessions::tests::record(key, placement)
                };
                state.create_session(&record, None, found).unwrap();
            }
            let to = disk.root.join("new/web");
            std::fs::create_dir(disk.root.join("new")).unwrap();
            std::fs::rename(&from, &to).unwrap();
            std::fs::rename(disk.root.join("old/app.workers"), disk.root.join("new/web.workers")).unwrap();
            Self {
                disk,
                state,
                from,
                to,
                project,
            }
        }

        fn there(&self) -> Repository {
            Repository::at(&self.to).unwrap()
        }

        fn relocation(&self) -> Relocation {
            Relocation::new(&self.from, &self.to).unwrap()
        }

        fn found(&self) -> MovedProject {
            self.state.project_moved(&self.from, &self.there()).unwrap().unwrap()
        }

        fn in_use(&self) -> Option<InUse> {
            self.state
                .place_in_use(&self.found(), &self.relocation(), &self.there())
                .unwrap()
        }

        fn tell(&self) {
            self.state
                .move_project(&self.found(), &self.relocation(), &self.there(), &[])
                .unwrap();
        }

        fn trust(&self, path: &Path) -> TrustAnswer {
            let source = Repository::at(path).unwrap();
            let key = TrustKey::Repository {
                source: &source,
                clone: None,
            };
            self.state.trust(key).unwrap()
        }

        fn count(&self, rows: &str) -> i64 {
            self.state
                .conn()
                .query_row(&format!("SELECT count(*) FROM {rows}"), [], |row| row.get(0))
                .unwrap()
        }
    }

    fn stopped(file: &str) -> Lifecycle {
        Lifecycle::Stopped { file: file.into() }
    }

    fn yes() -> TrustRecord {
        TrustRecord {
            decision: Decision::Trusted,
            grants: Default::default(),
            decided_at: 1,
        }
    }

    #[test]
    fn a_moved_project_keeps_its_number_and_what_is_its() {
        let moved = Moved::new();
        let target = Target {
            repository: "o/r".to_string().try_into().unwrap(),
            branch: "main".into(),
        };
        let shipping = |source: &Path| Shipping {
            source: source.into(),
            directory: "tasks/1".into(),
        };
        let mut queue = Queue::default();
        queue.ask(
            shipping(&moved.from),
            Recipient::Session { session: 1 },
            AskedBy::ShipTask,
        );
        moved.state.put_merge_queue(&target, &queue).unwrap();
        let files = [PathBuf::from("/s/1.jsonl"), "/s/2.jsonl".into()];
        assert_eq!(moved.state.project_conversations(moved.project).unwrap(), files);
        let copy = (files[0].clone(), PathBuf::from("/t/1.jsonl"));
        moved
            .state
            .move_project(
                &moved.found(),
                &moved.relocation(),
                &moved.there(),
                std::slice::from_ref(&copy),
            )
            .unwrap();
        let project = moved.state.project(moved.project).unwrap().unwrap();
        assert_eq!(
            (project.path.as_path(), project.name.as_str()),
            (moved.to.as_path(), "web")
        );
        let found = moved.state.source_found(&moved.there()).unwrap();
        assert_eq!(found.project, Some(moved.project), "opened there, it's the same one");
        let sessions = moved.state.sessions().unwrap();
        assert_eq!(sessions.iter().map(|r| r.key).collect::<Vec<_>>(), [1, 2]);
        assert!(sessions.iter().all(|record| record.project == moved.to));
        assert_eq!(sessions[0].placement.file(), Some(&copy.1));
        let workers = moved.disk.root.join("new/web.workers");
        assert_eq!(sessions[1].workspace(), Some(workers.join("fix")));
        assert_eq!(
            moved.state.kept_clones(moved.project).unwrap()[0].path,
            workers.join("fix")
        );
        assert!(!moved.state.path_shared(&moved.from).unwrap());
        // It has its place in the line by the new path.
        let mut queue = moved.state.merge_queue(&target).unwrap();
        assert!(
            !queue.source_moved(&moved.from, &moved.to),
            "nothing is left of the old one"
        );
        assert!(queue.source_moved(&moved.to, &moved.from));
        // What comes to the old place is another project.
        let other = moved.disk.repository("old/app");
        let found = moved.state.source_found(&Repository::at(&other).unwrap()).unwrap();
        assert_ne!(found.project, Some(moved.project));
    }

    #[test]
    fn only_the_very_repository_is_the_moved_project() {
        let moved = Moved::new();
        let there = |path: &Path| {
            let found = Repository::at(path).unwrap();
            moved.state.project_moved(&moved.from, &found).unwrap()
        };
        assert_eq!(there(&moved.to), Some(moved.found()));
        // A clone of it has its history, not its log.
        let clone = moved.disk.root.join("clone");
        let args = ["clone", "-q", "new/web", "clone"];
        Disk::git(&moved.disk.root, &args);
        assert_eq!(there(&clone), None);
        assert_eq!(there(&moved.disk.repository("other")), None);
        // On another disk every folder is a new one: only the log says it's the same.
        let disk = moved.disk.root.join("disk");
        let copied = std::process::Command::new("cp")
            .arg("-R")
            .args([&moved.to, &disk])
            .status();
        assert!(copied.unwrap().success());
        assert_eq!(there(&disk), Some(moved.found()));
    }

    #[test]
    fn no_answer_comes_along_or_was_waiting() {
        let moved = Moved::new();
        let (state, found) = (&moved.state, moved.found());
        state.set_trust(TrustRow::Source(found.found), &yes()).unwrap();
        let fnox = state.ask_fnox(found.found, "contents").unwrap();
        state.set_trust(fnox, &yes()).unwrap();
        // The new place was opened and trusted before Piton was told.
        let opened = state.source_found(&moved.there()).unwrap();
        assert_ne!(opened.project, Some(moved.project));
        state.set_trust(TrustRow::Source(opened), &yes()).unwrap();
        let fnox = state.ask_fnox(opened, "contents").unwrap();
        state.set_trust(fnox, &yes()).unwrap();
        assert!(matches!(moved.trust(&moved.to), TrustAnswer::Given(_)));
        let local = |place: &Path| place.join(".piton/config.local.toml");
        for place in [&moved.from, &moved.to] {
            state
                .claim_local_files(&[(local(place), true)], &moved.there())
                .unwrap();
        }
        assert_eq!(moved.in_use(), None);
        moved.tell();
        assert_eq!(moved.trust(&moved.to), TrustAnswer::Never);
        for rows in ["trust", "fnox_trust", "local_file_claims"] {
            assert_eq!(moved.count(rows), 0, "{rows}");
        }
        assert_eq!(
            state.project(opened.project.unwrap()).unwrap(),
            None,
            "the empty one is gone"
        );
    }

    #[test]
    fn a_local_file_seen_in_git_counts_at_both_places() {
        let moved = Moved::new();
        let local = |place: &Path| place.join(".piton/config.local.toml");
        moved.state.saw_local_file(&local(&moved.from)).unwrap();
        moved.tell();
        for place in [&moved.from, &moved.to] {
            let known = moved.state.local_file(&local(place), &moved.there()).unwrap();
            assert_eq!(known, crate::config::Known::CameWithGit);
        }
    }

    #[test]
    fn a_place_that_is_used_is_told() {
        let moved = Moved::new();
        assert_eq!(moved.in_use(), None);
        let opened = moved.state.source_found(&moved.there()).unwrap();
        assert_eq!(moved.in_use(), None, "only opened");
        let workers = moved.disk.root.join("new/web.workers");
        moved.state.clone_folder(&moved.to, &workers.join("listed")).unwrap();
        assert_eq!(moved.in_use(), None, "one that's only listed");
        let made = WorkerInfo {
            path: workers.join("made"),
            source: moved.to.clone(),
            label: "made".into(),
            item_id: Some("github:o/r#1".into()),
            base: Base::Recorded { branch: "main".into() },
        };
        let clone = Repository::imagined(&made.path, 900);
        moved
            .state
            .worker_made(opened.project.unwrap(), &made, &clone, 1)
            .unwrap();
        assert_eq!(moved.in_use(), Some(InUse::Workers));
        moved.state.worker_deleted(&made.path, 2).unwrap();
        let record = Record {
            project: moved.to.clone(),
            ..crate::state::sessions::tests::record(
                3,
                Placement::Source {
                    lifecycle: stopped("/s/3.jsonl"),
                },
            )
        };
        moved.state.create_session(&record, None, opened).unwrap();
        assert_eq!(moved.in_use(), Some(InUse::Sessions));
        // Asked all the same, nothing changes.
        let (found, relocation) = (moved.found(), moved.relocation());
        assert!(
            moved
                .state
                .move_project(&found, &relocation, &moved.there(), &[])
                .is_err()
        );
        assert_eq!(moved.state.project(moved.project).unwrap().unwrap().path, moved.from);
        moved.state.delete_session(3).unwrap();
        assert_eq!(moved.in_use(), None);
    }

    /// A project is moved to where another one was, which was deleted by hand: that one keeps what it has.
    #[test]
    fn a_project_that_was_at_the_new_place_keeps_its_own() {
        let moved = Moved::new();
        let aside = moved.disk.root.join("aside");
        std::fs::rename(&moved.to, &aside).unwrap();
        let before = moved.disk.repository("new/web");
        let other = moved.state.source_found(&Repository::at(&before).unwrap()).unwrap();
        let other = other.project.unwrap();
        std::fs::remove_dir_all(&before).unwrap();
        std::fs::rename(&aside, &moved.to).unwrap();
        assert_eq!(moved.in_use(), None);
        moved.tell();
        assert!(moved.state.project(other).unwrap().is_some());
        let found = moved.state.source_found(&moved.there()).unwrap();
        assert_eq!(found.project, Some(moved.project));
    }
}
