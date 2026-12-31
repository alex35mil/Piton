//! Statuses that moved: an Epic's or a parent Task's agent hears of its children's, and each is written to its tracker
//! (`tracker/publish.rs`), which only the daemon does. What's owed is kept with the entity (`relations::Publication`), in the
//! transaction that moved it, so nothing is lost when a write fails or the daemon stops: this file only drives it. One task
//! per project writes, and always the Status worked out then.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use super::{Daemon, lock};
use crate::{
    project::place::CheckoutPlace,
    relations::{CHECKED_AFTER_MS, Publication, TrackerItem, TrackerItemStatus},
    session::now_ms,
    state::StatusPublication,
    tracker::publish::Published,
};

/// The waits between a run's tries: three in about two minutes.
const RETRIES: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(90)];
/// How long after [`CHECKED_AFTER_MS`] a check reads, so it's never early.
const CHECK_MARGIN_MS: u64 = 1_000;

/// The projects whose Statuses are being written now.
#[derive(Debug, Default)]
pub(super) struct Publishing(BTreeSet<PathBuf>);

/// Which owed Statuses start a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owed {
    /// Ones never tried. One whose tries all failed waits for a better moment.
    New,
    /// Every one: the tracker was just reached, or the daemon started.
    Any,
}

impl Owed {
    fn takes(self, publication: &Publication) -> bool {
        match (publication, self) {
            (Publication::Owed { problem: None, .. }, _) | (Publication::Owed { problem: Some(_), .. }, Owed::Any) => {
                true
            }
            (Publication::Owed { problem: Some(_), .. }, Owed::New)
            | (Publication::Settled | Publication::Published { .. }, _) => false,
        }
    }
}

impl Daemon {
    /// Something in `source` may have moved a Status: its parents are told, work it blocked is, and what's new is written.
    pub(super) fn statuses_moved(self: &Arc<Self>, source: &Path) {
        let moved = lock(&self.state).take_moved_statuses(source);
        match moved {
            Ok(moved) => {
                for (item, lifecycle) in moved {
                    self.child_status(source, &item, TrackerItemStatus::Lifecycle { lifecycle });
                }
            }
            Err(e) => crate::log!("{}: can't read the Statuses that moved: {e}", source.display()),
        }
        self.blockers_moved(source, &[]);
        self.publish_statuses(source, Owed::New);
    }

    /// At start: what a stopped daemon still owed is written, and what it wrote last is checked.
    pub(super) fn publish_at_start(self: &Arc<Self>) {
        let sources = match lock(&self.state).workflow_entity_sources() {
            Ok(sources) => sources,
            Err(e) => return crate::log!("statuses: can't read the projects: {e}"),
        };
        for source in sources {
            for publication in self.publications(&source) {
                match publication.publication {
                    Publication::Published { at, .. } => self.check_later(&source, publication.item, at),
                    Publication::Owed { .. } | Publication::Settled => {}
                }
            }
            self.publish_statuses(&source, Owed::Any);
        }
    }

    /// Whether the tracker still has to get a Status of `source`'s.
    pub(super) fn owes_statuses(&self, source: &Path) -> bool {
        self.publications(source)
            .iter()
            .any(|p| Owed::Any.takes(&p.publication))
    }

    /// Writes `source`'s owed Statuses in the background, unless that's going on already.
    pub(super) fn publish_statuses(self: &Arc<Self>, source: &Path, which: Owed) {
        if !self.publications(source).iter().any(|p| which.takes(&p.publication)) {
            return;
        }
        if !lock(&self.publishing).0.insert(source.to_path_buf()) {
            return;
        }
        let (daemon, source) = (self.clone(), source.to_path_buf());
        tokio::spawn(async move {
            let mut failed = 0;
            loop {
                let owed: Vec<StatusPublication> = daemon
                    .publications(&source)
                    .into_iter()
                    .filter(|p| Owed::Any.takes(&p.publication))
                    .collect();
                let new = owed.iter().any(|p| Owed::New.takes(&p.publication));
                if owed.is_empty() || (!new && failed > RETRIES.len()) {
                    break;
                }
                if !new && let Some(wait) = failed.checked_sub(1).and_then(|n: usize| RETRIES.get(n)) {
                    tokio::time::sleep(*wait).await;
                }
                let mut all = true;
                for owed in owed {
                    all &= daemon.publish_status(&source, owed).await;
                }
                failed = if all { 0 } else { failed + 1 };
                daemon.context_relations_changed(&source);
            }
            lock(&daemon.publishing).0.remove(&source);
            // One that moved as this run ended started none.
            daemon.publish_statuses(&source, Owed::New);
        });
    }

    /// Writes one Status and keeps what became of it. Whether it's done with.
    async fn publish_status(self: &Arc<Self>, source: &Path, owed: StatusPublication) -> bool {
        // The one owed now: it may have moved since the list was read.
        let now = self.publications(source).into_iter().find(|p| p.entity == owed.entity);
        let Some(StatusPublication {
            entity,
            item,
            lifecycle,
            publication: Publication::Owed { attempt, .. },
        }) = now
        else {
            return true;
        };
        let result = {
            let config = self.config();
            let reads = self.tracker_reads();
            let context = self.tracker_context(&config, &reads);
            match CheckoutPlace::kept_source(source) {
                Ok(place) => crate::tracker::publish::publish(&context, &place, &item.id, lifecycle).await,
                Err(refusal) => Err(crate::launch::LaunchError::from(refusal).into()),
            }
        };
        let at = now_ms();
        let (next, done) = match result {
            Ok(Published::Written) => {
                crate::log!("{}: Status is {lifecycle:?} on the tracker", item.id);
                (Publication::Published { at, attempt }, true)
            }
            Ok(Published::NoTracker) => (Publication::Settled, true),
            Err(e) => {
                crate::log!("{}: can't write its Status {lifecycle:?}: {e}", item.id);
                let problem = Some(e.to_string());
                (Publication::Owed { attempt, problem }, false)
            }
        };
        let kept = lock(&self.state).status_sent(entity, lifecycle, &next);
        if let Err(e) = kept {
            crate::log!("{}: can't keep what became of its Status: {e}", item.id);
        }
        if let Publication::Published { at, .. } = next {
            self.check_later(source, item, at);
        }
        done
    }

    /// Reads `item` once a Status written at `at` has settled on the tracker: an automation may have changed it.
    fn check_later(self: &Arc<Self>, source: &Path, item: TrackerItem, at: u64) {
        let (daemon, source) = (self.clone(), source.to_path_buf());
        tokio::spawn(async move {
            let due = at.saturating_add(CHECKED_AFTER_MS + CHECK_MARGIN_MS);
            tokio::time::sleep(Duration::from_millis(due.saturating_sub(now_ms()))).await;
            // A newer write has its own check, and another read may have settled this one.
            let waiting = daemon.publications(&source).into_iter().any(|p| {
                p.item.id == item.id
                    && match p.publication {
                        Publication::Published { at: written, .. } => written == at,
                        Publication::Owed { .. } | Publication::Settled => false,
                    }
            });
            if waiting {
                daemon.read_status(&source, &item).await;
            }
        });
    }

    /// Reads `item`'s Status on the tracker and keeps it, with what it means for the work.
    async fn read_status(self: &Arc<Self>, source: &Path, item: &TrackerItem) {
        let Ok(place) = CheckoutPlace::kept_source(source) else {
            return;
        };
        let read = self.read_live(&place, std::slice::from_ref(&item.id), &[], None).await;
        for (id, state) in read.live.items {
            if id == item.id {
                let facts = TrackerItem {
                    url: state.url.or(item.url.clone()),
                    ..item.clone()
                };
                self.tracker_item_read(source, &facts, state.status, read.last.at);
            }
        }
        self.relations_changed(source);
    }

    fn publications(&self, source: &Path) -> Vec<StatusPublication> {
        match lock(&self.state).status_publications(source) {
            Ok(publications) => publications,
            Err(e) => {
                crate::log!("{}: can't read the Statuses it owes: {e}", source.display());
                Vec::new()
            }
        }
    }
}
