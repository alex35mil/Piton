//! When an attempt's folder is looked at: soon after something in it changed, and again and again while changes go on, with a
//! pause in between. One task runs the passes, one at a time. Changes in `scratch/` and of hidden files start none.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    time::Instant,
};

use super::saving::Next;
use crate::{
    project::identity::ProjectId,
    session::lock,
    work_files::{AttemptFolder, KeptAs},
};

/// From a change to the pass: a write is often several events.
const SETTLE: Duration = Duration::from_millis(100);
/// From the end of a pass to the next one over the same folder.
const PAUSE: Duration = Duration::from_millis(300);
/// To the next try after a failure that isn't about the files.
const RETRY: Duration = Duration::from_secs(10);

/// What's to be looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Changed {
    Folder(ProjectId, AttemptFolder),
    /// Any of the project's: the system lost events, or the folder of them all changed.
    Project(ProjectId),
}

pub struct Watching {
    changes: UnboundedSender<Changed>,
    /// None when this system gives no watcher.
    watcher: Option<Mutex<RecommendedWatcher>>,
    /// The folders that are watched (`<source>/.piton/.local/work`), and whose they are.
    roots: Arc<Mutex<BTreeMap<PathBuf, ProjectId>>>,
}

impl Watching {
    pub fn new() -> (Self, UnboundedReceiver<Changed>) {
        let (changes, receiver) = tokio::sync::mpsc::unbounded_channel();
        let roots: Arc<Mutex<BTreeMap<PathBuf, ProjectId>>> = Arc::default();
        let (known, sender) = (roots.clone(), changes.clone());
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            for changed in concerned(&lock(&known), event) {
                let _ = sender.send(changed);
            }
        });
        let watcher = match watcher {
            Ok(watcher) => Some(Mutex::new(watcher)),
            Err(e) => {
                crate::log!("work files: can't watch them ({e}); they're saved when work starts and ends");
                None
            }
        };
        let watching = Self {
            changes,
            watcher,
            roots,
        };
        (watching, receiver)
    }

    /// Watches the project's work folders at `root`, which is there, until the daemon ends, and no longer where they were before.
    /// Everything in it is looked at once, for what changed before.
    pub fn watch(&self, root: &Path, project: ProjectId) {
        let left: Vec<PathBuf> = {
            let mut roots = lock(&self.roots);
            let left = roots.extract_if(.., |at, of| *of == project && at != root);
            left.map(|(at, _)| at).collect()
        };
        for left in left {
            if let Some(watcher) = &self.watcher {
                let _ = lock(watcher).unwatch(&left);
            }
        }
        let known = lock(&self.roots).insert(root.into(), project);
        if known == Some(project) {
            return;
        }
        if known.is_none()
            && let Some(watcher) = &self.watcher
            && let Err(e) = lock(watcher).watch(root, RecursiveMode::Recursive)
        {
            lock(&self.roots).remove(root);
            crate::log!("work files: can't watch {} ({e})", root.display());
        }
        self.look(Changed::Project(project));
    }

    pub fn look(&self, changed: Changed) {
        let _ = self.changes.send(changed);
    }
}

/// What an event is about.
fn concerned(roots: &BTreeMap<PathBuf, ProjectId>, event: notify::Result<notify::Event>) -> Vec<Changed> {
    let event = match event {
        Ok(event) if !event.need_rescan() => event,
        // Nobody knows what was missed.
        Ok(_) | Err(_) => return roots.values().map(|project| Changed::Project(*project)).collect(),
    };
    let about = |path: &PathBuf| {
        let (rest, project) = roots
            .iter()
            .find_map(|(root, project)| Some((path.strip_prefix(root).ok()?, *project)))?;
        let Some(rest) = rest.to_str().filter(|rest| !rest.is_empty()) else {
            return Some(Changed::Project(project));
        };
        let (folder, inside) = AttemptFolder::containing(rest)?;
        let counts = inside.is_empty() || KeptAs::of(inside) != KeptAs::Nothing;
        counts.then_some(Changed::Folder(project, folder))
    };
    let mut changed: Vec<Changed> = event.paths.iter().filter_map(about).collect();
    changed.sort();
    changed.dedup();
    changed
}

/// Runs `pass` for each folder that changed, until nobody can report a change any more. `folders` are a project's that are worked on. Both block.
pub async fn run<P, F>(mut changes: UnboundedReceiver<Changed>, folders: F, pass: P)
where
    P: Fn(ProjectId, AttemptFolder) -> Next + Send + Sync + 'static,
    F: Fn(ProjectId) -> Vec<AttemptFolder> + Send + Sync + 'static,
{
    type Key = (ProjectId, AttemptFolder);
    let (pass, folders) = (Arc::new(pass), Arc::new(folders));
    let mut due: BTreeMap<Key, Instant> = BTreeMap::new();
    let mut ended: BTreeMap<Key, Instant> = BTreeMap::new();
    loop {
        let next = due.iter().min_by_key(|(_, at)| **at).map(|(key, at)| (*key, *at));
        let changed = match next {
            None => match changes.recv().await {
                Some(changed) => changed,
                None => return,
            },
            Some((key, at)) => tokio::select! {
                biased;
                // A pass that's due comes first, however many changes there are.
                () = tokio::time::sleep_until(at) => {
                    due.remove(&key);
                    let pass = pass.clone();
                    let next = tokio::task::spawn_blocking(move || pass(key.0, key.1)).await;
                    let now = Instant::now();
                    ended.insert(key, now);
                    match next.unwrap_or(Next::Later) {
                        Next::AtAChange => {}
                        Next::Soon => drop(due.insert(key, now + PAUSE)),
                        Next::Later => drop(due.insert(key, now + RETRY)),
                    }
                    continue;
                }
                changed = changes.recv() => match changed {
                    Some(changed) => changed,
                    None => return,
                },
            },
        };
        let keys: Vec<Key> = match changed {
            Changed::Folder(project, folder) => vec![(project, folder)],
            Changed::Project(project) => {
                let folders = folders.clone();
                let all = tokio::task::spawn_blocking(move || folders(project)).await;
                all.unwrap_or_default()
                    .into_iter()
                    .map(|folder| (project, folder))
                    .collect()
            }
        };
        for key in keys {
            let settled = Instant::now() + SETTLE;
            let at = match ended.get(&key) {
                Some(ended) => settled.max(*ended + PAUSE),
                None => settled,
            };
            // The first change counts, so a folder that changes all the time is looked at too.
            due.entry(key).and_modify(|due| *due = at.min(*due)).or_insert(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::ItemNumber;

    #[test]
    fn a_change_says_which_folder_to_look_at() {
        let project = ProjectId(7);
        let roots = BTreeMap::from([(PathBuf::from("/app/.piton/.local/work"), project)]);
        let folder = |item, attempt| {
            Changed::Folder(
                project,
                AttemptFolder {
                    item: ItemNumber(item),
                    attempt,
                },
            )
        };
        let about = |paths: &[&str]| {
            let event = paths.iter().fold(notify::Event::default(), |event, path| {
                event.add_path(Path::new("/app/.piton/.local/work").join(path))
            });
            concerned(&roots, Ok(event))
        };
        assert_eq!(about(&["P-1/plan.md"]), [folder(1, 1)]);
        assert_eq!(about(&["P-1/attempt-2/designs/a.html"]), [folder(1, 2)]);
        assert_eq!(
            about(&["P-1/plan.md", "P-1/notes.md", "P-2/x"]),
            [folder(1, 1), folder(2, 1)]
        );
        assert_eq!(about(&["P-1"]), [folder(1, 1)]);
        assert_eq!(about(&[""]), [Changed::Project(project)]);
        for nothing in [
            "P-1/scratch/plan.md",
            "P-1/scratch",
            "P-1/.plan.md.swp",
            "P-1/attempt-2/scratch/x",
            "x",
        ] {
            assert_eq!(about(&[nothing]), [], "{nothing}");
        }
        let lost = notify::Event::default().set_flag(notify::event::Flag::Rescan);
        assert_eq!(concerned(&roots, Ok(lost)), [Changed::Project(project)]);
        let elsewhere = notify::Event::default().add_path("/other/P-1/plan.md".into());
        assert_eq!(concerned(&roots, Ok(elsewhere)), []);
    }
}
