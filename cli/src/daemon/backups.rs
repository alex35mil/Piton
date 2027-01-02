//! When the daemon makes a backup of its state (`crate::backups`), and what the apps are told when it can't.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use jiff::civil::Date;
use tokio::sync::{Notify, oneshot};

use super::Daemon;
use crate::{
    backups::{BackupError, Backups, Made},
    session::lock,
};

/// The first look comes once the sessions are back.
const FIRST: Duration = Duration::from_secs(60);
/// How often the daemon looks whether today's is there. Also how soon a failed one is tried again.
const EVERY: Duration = Duration::from_secs(60 * 60);
/// From when on the apps are told that one still isn't done.
const LONG: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(super) struct Daily {
    /// The folder is another one now.
    moved: Notify,
    problem: Mutex<Option<Problem>>,
    /// The newest copy seen in a folder, to name it while its disk is away.
    seen: Mutex<Option<(PathBuf, Date)>>,
}

/// What's wrong with the backups, in the words the apps show.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Problem {
    /// There's none of today.
    NotMade(String),
    /// There is, and it lacks something.
    Lacks(String),
}

impl Problem {
    fn text(&self) -> &str {
        match self {
            Problem::NotMade(text) | Problem::Lacks(text) => text,
        }
    }
}

/// What a look at the folder came to.
enum Look {
    /// Today's was there already.
    There(Date),
    Made(Date, Made),
    Failed {
        why: BackupError,
        last: Last,
    },
}

/// The newest copy in a folder where today's failed.
enum Last {
    Of(Date),
    None,
    /// The folder can't be read.
    Unknown,
}

fn look(backups: &Backups, folder: &Path) -> Look {
    let today = jiff::Zoned::now().date();
    let last = match backups.days(folder) {
        Ok(days) if days.contains(&today) => return Look::There(today),
        Ok(days) => days.last().map_or(Last::None, |day| Last::Of(*day)),
        Err(_) => Last::Unknown,
    };
    match backups.make(folder, today) {
        Ok(made) => Look::Made(today, made),
        Err(why) => Look::Failed { why, last },
    }
}

impl Daemon {
    /// Makes a backup each day for as long as the daemon runs, and one at once in a newly chosen folder.
    pub(super) fn back_up_daily(self: &Arc<Self>) {
        let daemon = self.clone();
        tokio::spawn(async move {
            let mut wait = FIRST;
            loop {
                let _ = tokio::time::timeout(wait, daemon.backups.moved.notified()).await;
                daemon.back_up().await;
                wait = EVERY;
            }
        });
    }

    pub(super) fn backup_folder_changed(&self) {
        self.backups.moved.notify_one();
    }

    pub(super) fn backup_problem(&self) -> Option<String> {
        lock(&self.backups.problem)
            .as_ref()
            .map(|problem| problem.text().to_string())
    }

    /// On a thread of its own, which the daemon doesn't wait for when it ends: macOS holds the first access to another disk or
    /// a synced folder until the user answered, and a network disk can hang.
    async fn back_up(&self) {
        let config = self.config();
        let folder = config.backup_folder();
        let backups = Backups::new(&config.state_dir(), &self.host_id);
        let (tell, mut ended) = oneshot::channel();
        let there = folder.clone();
        let started = std::thread::Builder::new().name("backup".into()).spawn(move || {
            let _ = tell.send(look(&backups, &there));
        });
        if let Err(e) = started {
            crate::log!("backup: can't start: {e}");
            return;
        }
        let looked = match tokio::time::timeout(LONG, &mut ended).await {
            Ok(looked) => looked,
            Err(_) => {
                let shown = folder.display();
                self.backup_problem_is(Some(Problem::NotMade(format!(
                    "Today's backup in {shown} isn't done yet. macOS may be asking on the Mac whether Piton may use the folder"
                ))));
                ended.await
            }
        };
        let seen = match &looked {
            Ok(
                Look::There(day)
                | Look::Made(day, _)
                | Look::Failed {
                    last: Last::Of(day), ..
                },
            ) => Some(*day),
            Ok(Look::Failed { .. }) | Err(_) => None,
        };
        if let Some(day) = seen {
            *lock(&self.backups.seen) = Some((folder.clone(), day));
        }
        let problem = match looked {
            Ok(Look::There(_)) => match lock(&self.backups.problem).clone() {
                Some(lacks @ Problem::Lacks(_)) => Some(lacks),
                Some(Problem::NotMade(_)) | None => None,
            },
            Ok(Look::Made(_, Made { lost: 0 })) => {
                crate::log!("backup: made in {}", folder.display());
                None
            }
            Ok(Look::Made(_, Made { lost })) => Some(Problem::Lacks(format!(
                "Today's backup lacks {lost} file{} of your items or unsent prompts: Piton's own folder doesn't have {} any more",
                if lost == 1 { "" } else { "s" },
                if lost == 1 { "it" } else { "them" },
            ))),
            Ok(Look::Failed { why, last }) => {
                let last = match (last, &*lock(&self.backups.seen)) {
                    (Last::Unknown, Some((of, day))) if *of == folder => Last::Of(*day),
                    (last, _) => last,
                };
                Some(Problem::NotMade(failed(&folder, &why, last)))
            }
            // It panicked.
            Err(_) => Some(Problem::NotMade(format!(
                "Today's backup in {} failed. Piton's log says more",
                folder.display()
            ))),
        };
        self.backup_problem_is(problem);
    }

    fn backup_problem_is(&self, problem: Option<Problem>) {
        let mut kept = lock(&self.backups.problem);
        if *kept == problem {
            return;
        }
        if let Some(problem) = &problem {
            crate::log!("backup: {}", problem.text());
        }
        *kept = problem;
        drop(kept);
        let _ = self.list_changed.send(());
    }
}

fn failed(folder: &Path, why: &BackupError, last: Last) -> String {
    let last = match last {
        Last::Of(day) => format!(". The last one there is from {day}"),
        Last::None => ". There's none there yet".into(),
        Last::Unknown => String::new(),
    };
    format!("Today's backup in {} failed: {why}{last}", folder.display())
}
