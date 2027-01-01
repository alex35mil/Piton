//! What the chats' list shows of each scope's configuration: the default models and gates its chats follow. Working them out
//! starts Git and fnox (`Daemon::place_trust`), and a list is built for every change of any session, so the list shows the
//! last ones worked out. They're worked out again in the background when something they come from changed, and the list is
//! sent again when they did.
//!
//! They're for showing only. What starts or allows something reads the configuration anew: `chat_models`, `chat_session_gates`,
//! and the user's changes in a chat, which say what they were made over (`chat_choose`) or change one gate (`chat_set_gates`).

use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{configured_gates, configured_models, gates_over};
use crate::{
    chat::{Chat, ChatScope, models::ChatModelsView},
    config::{ConfigError, KeptGrants, PITON_DIR},
    daemon::Daemon,
    pi::models::ModelChoice,
    session::{gates::Gates, lock},
};

/// When defaults that couldn't be read are read again though no file changed: Git that couldn't run leaves no trace in one.
const RETRY: Duration = Duration::from_secs(30);

/// The oldest a list shows without a look: for what no watched file shows, such as a branch made in another worktree.
const OLDEST: Duration = Duration::from_secs(300);

/// What a project's chats, or the Assistant, follow until the user chooses otherwise, as the list shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ChatDefaults {
    gates: Gates,
    models: ModelChoice,
}

impl ChatDefaults {
    /// `Daemon::chat_gates`, over these defaults.
    pub(super) fn gates(&self, chat: &Chat) -> Option<Gates> {
        gates_over(chat, || self.gates)
    }

    /// `Daemon::chat_models_view`, over these defaults.
    pub(super) fn models(&self, chat: &Chat) -> ChatModelsView {
        ChatModelsView {
            chosen: chat.models.clone(),
            default: self.models.clone(),
        }
    }
}

/// Each scope's defaults as the list shows them, by project; the Assistant's under none.
#[derive(Default)]
pub(in crate::daemon) struct ShownDefaults(Mutex<BTreeMap<Option<PathBuf>, Shown>>);

#[derive(Default)]
struct Shown {
    /// The last ones worked out; the built-in ones before that, and when they couldn't be read.
    defaults: ChatDefaults,
    work: Work,
}

/// Where working them out stands.
#[derive(Default)]
enum Work {
    #[default]
    NotYet,
    Running,
    Done {
        from: Inputs,
        at: Instant,
        read: bool,
    },
}

impl Work {
    fn due(&self, trust: u64, now: Instant) -> bool {
        match self {
            Work::NotYet => true,
            Work::Running => false,
            Work::Done { from, at, read } => {
                let age = now.saturating_duration_since(*at);
                age >= OLDEST || (!read && age >= RETRY) || from.changed(trust)
            }
        }
    }
}

/// What defaults were worked out from, as it was just before.
struct Inputs {
    files: BTreeMap<PathBuf, Stamp>,
    /// `State::trust_changes`.
    trust: u64,
}

impl Inputs {
    fn of(files: impl IntoIterator<Item = PathBuf>, trust: u64) -> Self {
        Self {
            files: files
                .into_iter()
                .map(|file| {
                    let stamp = Stamp::of(&file);
                    (file, stamp)
                })
                .collect(),
            trust,
        }
    }

    /// These and the files of `earlier`.
    fn and(mut self, earlier: Inputs) -> Self {
        self.files.extend(earlier.files);
        self
    }

    fn changed(&self, trust: u64) -> bool {
        self.trust != trust || self.files.iter().any(|(file, stamp)| Stamp::of(file) != *stamp)
    }
}

/// How a file or folder looks without reading it: itself, and what it leads to when it's a link.
#[derive(Debug, PartialEq, Eq)]
enum Stamp {
    /// A repository's `.git`: only which one it is, since Git makes and removes files in it all the time.
    Repository(Option<(u64, u64)>),
    File {
        entry: Option<Looks>,
        target: Option<Looks>,
    },
}

type Looks = (u64, u64, u64, (i64, i64), (i64, i64));

impl Stamp {
    fn of(file: &Path) -> Self {
        let looks = |found: std::io::Result<std::fs::Metadata>| {
            found.ok().map(|m| {
                let (modified, changed) = ((m.mtime(), m.mtime_nsec()), (m.ctime(), m.ctime_nsec()));
                (m.dev(), m.ino(), m.size(), modified, changed)
            })
        };
        match file.ends_with(".git") {
            true => Stamp::Repository(file.symlink_metadata().ok().map(|m| (m.dev(), m.ino()))),
            false => Stamp::File {
                entry: looks(file.symlink_metadata()),
                target: looks(file.metadata()),
            },
        }
    }
}

/// The files besides `watch` that change what it was resolved from: whether each folder of the chain is a repository, and
/// what a fetch leaves beside an index, since a local file is looked for in the whole history.
fn beside(watch: &[PathBuf]) -> Vec<PathBuf> {
    watch
        .iter()
        .flat_map(|path| match path.file_name().and_then(|name| name.to_str()) {
            Some(PITON_DIR) => vec![path.with_file_name(".git")],
            Some("index") => vec![path.with_file_name("FETCH_HEAD"), path.with_file_name("packed-refs")],
            Some(_) | None => Vec::new(),
        })
        .collect()
}

impl Daemon {
    /// The defaults of `scope` for the list: the last ones worked out. Starts nothing here; when they're due, working them
    /// out goes on in the background.
    pub(super) fn shown_defaults(self: &Arc<Self>, scope: &ChatScope) -> ChatDefaults {
        let trust = lock(&self.state).trust_changes();
        let source = scope.source().map(Path::to_path_buf);
        let mut all = lock(&self.shown_defaults.0);
        let shown = all.entry(source.clone()).or_default();
        if shown.work.due(trust, Instant::now()) {
            let earlier = match std::mem::replace(&mut shown.work, Work::Running) {
                Work::Done { from, .. } => from.files.into_keys().collect(),
                Work::NotYet | Work::Running => Vec::new(),
            };
            let (daemon, scope) = (self.clone(), scope.clone());
            tokio::spawn(async move {
                let working = daemon.clone();
                let worked = tokio::task::spawn_blocking(move || working.work_out_defaults(&scope, earlier)).await;
                let worked = worked.unwrap_or_else(|e| {
                    crate::log!("chats: working out the defaults ended: {e}");
                    (Inputs::of([], trust), None)
                });
                daemon.show_defaults(source, worked);
            });
        }
        shown.defaults.clone()
    }

    /// `scope`'s defaults now, and what they come from; none when they can't be read. Starts Git and fnox. What couldn't be
    /// read may not say every file it comes from, so then the `earlier` ones count too: one of them may be what broke it.
    fn work_out_defaults(&self, scope: &ChatScope, earlier: Vec<PathBuf>) -> (Inputs, Option<ChatDefaults>) {
        // What they come from first, so a change meanwhile counts as one.
        let trust = lock(&self.state).trust_changes();
        let earlier = Inputs::of(earlier, trust);
        let from = Inputs::of(self.defaults_come_from(scope), trust);
        match self.chat_defaults(scope) {
            Ok(defaults) => (from, Some(defaults)),
            Err(_) => (from.and(earlier), None),
        }
    }

    /// Every path whose change can change `scope`'s defaults. Read granting nothing, so a file that can't be used is there
    /// too.
    fn defaults_come_from(&self, scope: &ChatScope) -> Vec<PathBuf> {
        let paths = self.config().paths.clone();
        let Some(source) = scope.source() else {
            return crate::config::resolve_global_project(&paths).map_or_else(|_| vec![paths.global], |all| all.watch);
        };
        // As `chat_config` finds it, so what's watched is what's read.
        let Ok(place) = self.project_source(source) else {
            return vec![source.to_path_buf()];
        };
        let workspace = place.workspace();
        let runtime = crate::launch::SessionRuntime::Sandbox;
        let mut files = match crate::config::resolve(&workspace, &paths, runtime, &KeptGrants::none()) {
            Ok(resolved) => resolved.watch,
            Err(_) => vec![source.join(PITON_DIR)],
        };
        files.extend(beside(&files));
        files.extend(crate::launch::fnox_watch(
            &self.integrations,
            &self.base_env,
            &workspace,
            &paths,
        ));
        files
    }

    /// What the chats of `scope`'s project (or the Assistant) follow until the user chooses otherwise, read now.
    fn chat_defaults(&self, scope: &ChatScope) -> Result<ChatDefaults, ConfigError> {
        let config = self.chat_config(scope)?;
        Ok(ChatDefaults {
            gates: configured_gates(&config),
            models: configured_models(&config).unwrap_or_default(),
        })
    }

    /// The list shows `worked` from now on, and is sent again when that's something else, or something changed meanwhile.
    fn show_defaults(&self, source: Option<PathBuf>, (from, worked): (Inputs, Option<ChatDefaults>)) {
        let trust = lock(&self.state).trust_changes();
        let read = worked.is_some();
        let defaults = worked.unwrap_or_default();
        let again = {
            let mut all = lock(&self.shown_defaults.0);
            let shown = all.entry(source).or_default();
            let again = shown.defaults != defaults || from.changed(trust);
            *shown = Shown {
                defaults,
                work: Work::Done {
                    from,
                    at: Instant::now(),
                    read,
                },
            };
            again
        };
        if again {
            let _ = self.list_changed.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(files: &[&Path], read: bool) -> Work {
        Work::Done {
            from: Inputs::of(files.iter().map(|file| file.to_path_buf()), 1),
            at: Instant::now(),
            read,
        }
    }

    #[test]
    fn worked_out_again_when_a_file_changes_comes_or_goes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let now = Instant::now();
        assert!(Work::NotYet.due(1, now));
        assert!(!Work::Running.due(2, now));

        let absent = done(&[&file], true);
        assert!(!absent.due(1, now));
        std::fs::write(&file, "a = 1").unwrap();
        assert!(absent.due(1, now), "it came");
        let there = done(&[&file], true);
        assert!(!there.due(1, now));
        std::fs::write(&file, "a = 2").unwrap();
        assert!(there.due(1, now), "it changed, its size the same");
        let changed = done(&[&file], true);
        std::fs::remove_file(&file).unwrap();
        assert!(changed.due(1, now), "it's gone");

        // A link's target counts, and so does the link.
        let target = dir.path().join("dotfiles.toml");
        std::fs::write(&target, "a = 1").unwrap();
        std::os::unix::fs::symlink(&target, &file).unwrap();
        let linked = done(&[&file], true);
        assert!(!linked.due(1, now));
        std::fs::write(&target, "a = 22").unwrap();
        assert!(linked.due(1, now));
    }

    #[test]
    fn worked_out_again_after_a_trust_answer_a_failure_and_a_while() {
        let now = Instant::now();
        let read = done(&[], true);
        assert!(!read.due(1, now));
        assert!(read.due(2, now), "an answer");
        assert!(!read.due(1, now + RETRY * 2));
        assert!(read.due(1, now + OLDEST * 2));
        let failed = done(&[], false);
        assert!(!failed.due(1, now));
        assert!(failed.due(1, now + RETRY * 2));
    }

    #[test]
    fn a_fetch_and_a_new_repository_are_seen_and_gits_own_files_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("app");
        std::fs::create_dir_all(project.join(".piton")).unwrap();
        let watch = [project.join(".piton"), project.join(".git/index")];
        let files = beside(&watch);
        assert_eq!(
            files,
            [
                project.join(".git"),
                project.join(".git/FETCH_HEAD"),
                project.join(".git/packed-refs"),
            ]
        );
        let paths: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        let now = Instant::now();
        let plain = done(&paths, true);
        std::fs::create_dir(project.join(".git")).unwrap();
        assert!(plain.due(1, now), "it became a repository");
        let repository = done(&paths, true);
        std::fs::write(project.join(".git/index.lock"), "").unwrap();
        assert!(!repository.due(1, now), "Git works in it");
        std::fs::write(project.join(".git/FETCH_HEAD"), "").unwrap();
        assert!(repository.due(1, now), "a fetch");
    }
}
