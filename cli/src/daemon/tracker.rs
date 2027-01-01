//! A workspace's tracker for the apps' creation route (`crate::tracker`): read with the credential a session there
//! would send, under the trust the user decided (never a new question).

use std::path::Path;

use super::Daemon;
use crate::{
    agreements::{Standing, Subject},
    project::place::CheckoutPlace,
    tracker::{self, List, Listing, Timings, TrackerError},
};

/// What a tracker read needs from the daemon besides its configuration: the user's trust decisions and the recorded
/// workers and agreements, as closures over the daemon. Built by [`Daemon::tracker_reads`], lent to a [`tracker::Context`].
pub(super) struct TrackerReads<'d, T, W> {
    pub trust: T,
    pub workers: W,
    pub standing: Box<StandingOf<'d>>,
    pub launch_trust: Box<LaunchTrustOf<'d>>,
    pub project: Box<ProjectOf<'d>>,
}

/// A place's project.
type ProjectOf<'d> = dyn Fn(&CheckoutPlace) -> Result<Option<crate::project::identity::ProjectId>, crate::launch::LaunchError>
    + Send
    + Sync
    + 'd;

/// What a launch in a place follows.
type LaunchTrustOf<'d> = dyn Fn(&CheckoutPlace, crate::trust::WorkspaceTrust) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError>
    + Send
    + Sync
    + 'd;

/// What the user said to a subject of a place's project.
type StandingOf<'d> = dyn Fn(&CheckoutPlace, &Subject) -> Result<Standing, TrackerError> + Send + Sync + 'd;

impl Daemon {
    /// The daemon's answers a tracker read asks for.
    pub(super) fn tracker_reads(
        &self,
    ) -> TrackerReads<
        '_,
        impl Fn(&CheckoutPlace) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError> + Send + Sync,
        impl Fn(&CheckoutPlace) -> Vec<crate::relations::WorkerRow> + Send + Sync,
    > {
        TrackerReads {
            trust: |place: &CheckoutPlace| self.place_files_trust(place),
            workers: |place: &CheckoutPlace| self.place_worker_rows(place),
            standing: Box::new(|place: &CheckoutPlace, subject: &Subject| self.standing(place, subject)),
            launch_trust: Box::new(|place: &CheckoutPlace, files| self.launch_trust(place, files)),
            project: Box::new(|place: &CheckoutPlace| Ok(self.project_of(place)?.project)),
        }
    }

    /// A tracker read's context: `config`, and `reads` (from [`Daemon::tracker_reads`]).
    pub(super) fn tracker_context<'a, T, W>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        reads: &'a TrackerReads<'a, T, W>,
    ) -> tracker::Context<'a>
    where
        T: Fn(&CheckoutPlace) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError> + Send + Sync,
        W: Fn(&CheckoutPlace) -> Vec<crate::relations::WorkerRow> + Send + Sync,
    {
        tracker::Context {
            config,
            integrations: &self.integrations,
            base_env: &self.base_env,
            trust: &reads.trust,
            workers: &reads.workers,
            standing: &*reads.standing,
            launch_trust: &*reads.launch_trust,
            project: &*reads.project,
            tokens: &self.tokens,
        }
    }

    /// One list of `workspace`'s tracker's open items that no worker is for yet.
    pub async fn tracker_issues(&self, workspace: &CheckoutPlace, list: List) -> Result<Listing, TrackerError> {
        let config = self.config();
        let reads = self.tracker_reads();
        let started = std::time::Instant::now();
        let (result, timings) = tracker::list(&self.tracker_context(&config, &reads), workspace, list).await;
        let what = match list {
            List::Priority => "priority list",
            List::Recent => "recent list",
        };
        log(what, workspace.checkout(), started, &timings, &result);
        result
    }

    /// `item` as its own tracker or forge has it, and no other server asked about it.
    pub async fn tracker_item(
        &self,
        workspace: &CheckoutPlace,
        item: &crate::relations::TrackerItem,
    ) -> Result<Listing, TrackerError> {
        let config = self.config();
        let reads = self.tracker_reads();
        let started = std::time::Instant::now();
        let (result, timings) = tracker::look_up(&self.tracker_context(&config, &reads), workspace, item).await;
        log("lookup", workspace.checkout(), started, &timings, &result);
        result
    }

    /// The open items of `workspace`'s tracker that `query` finds.
    pub async fn tracker_search(&self, workspace: &CheckoutPlace, query: &str) -> Result<Listing, TrackerError> {
        let config = self.config();
        let reads = self.tracker_reads();
        let started = std::time::Instant::now();
        let (result, timings) = tracker::search(&self.tracker_context(&config, &reads), workspace, query).await;
        log("search", workspace.checkout(), started, &timings, &result);
        result
    }
}

/// The outcome with each step's time, never the query or any credential: errors name variables and hosts, never
/// values.
fn log(
    what: &str,
    workspace: &Path,
    started: std::time::Instant,
    timings: &Timings,
    result: &Result<Listing, TrackerError>,
) {
    let ms = started.elapsed().as_millis();
    let place = workspace.display();
    match result {
        Ok(Listing::Ready { items, .. }) => {
            crate::log!("tracker {what} in {place}: {} items in {ms}ms ({timings})", items.len())
        }
        Ok(Listing::WorkflowsOff { .. }) => crate::log!("tracker {what} in {place}: workflows off ({ms}ms)"),
        Ok(Listing::NoTracker(_)) => crate::log!("tracker {what} in {place}: no tracker ({ms}ms)"),
        Err(e) => crate::log!("tracker {what} in {place} failed after {ms}ms ({timings}): {e}"),
    }
}
