//! Reading a live session's context facts for its widgets, off the session's task: its work item and pull requests (the
//! work relations, with their kept state, which a live read of the tracker and forge refreshes), what its checkout
//! changes (Git), and its account's rate limits. A read follows an event, never a timer: the session asks
//! (`context_wanted`) when a watcher comes and when a run settles; a write through the project's tracker or forge MCP
//! server reports itself (`context_changed`); a relation a session's workflow tools record does
//! (`Daemon::relations_changed`); and while the session is watched, a change to the checkout's Git state does
//! (`ContextWatch`). Reads are debounced per session, run in the background, and handed back as `ContextFacts` and
//! `ContextLimits`.
//!
//! The widgets are about the session: its current item (the latest it took up) in full, a parent's children, the items it
//! took up before (Work › History), and its branch or base. It draws from the relations first: a watcher coming and a
//! recorded relation send what's kept at once, before the debounced live read.
//!
//! The tracker and forge are read only while some app watches the session. What a read finds is kept in the relations
//! (`Source::Read`); the widgets show what's kept. A session's last read is reused for a minute while it covered every
//! item and pull request listed; a write through the tracker's or forge's servers drops it. A role whose read failed
//! writes nothing, so the kept values stay, with its problem. Nothing here runs for a session nobody watches.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use super::{Daemon, linked_work::OpenSessions, lock};
use crate::{
    project::place::CheckoutPlace,
    relations::{
        Kept, Lifecycle, LinkedRecord, RecordedPullRequest, SessionTrackerItem, Source, TrackerItem, TrackerItemId,
        TrackerItemStatus, TrackerItemView, WorkRecord,
    },
    session::{
        ContextWanted, SessionCmd, SessionKey,
        context::{
            BranchRow, ChildProgress, CurrentItem, During, Facts, HistoryItem, HistoryState, LimitsUse, LinkedWork,
            Problem, PullRequest, Work, WorkChild, WorkHistory, WorkItem,
        },
    },
};

/// How long a session's reads wait for more asks before they run.
const DEBOUNCE: Duration = Duration::from_secs(2);
/// How long a session's last live read is reused.
const LIVE_FOR: Duration = Duration::from_secs(60);
/// How long after a hold ends its recheck reads (ms): past the hold, so the read can correct the report.
const RECHECK_MARGIN_MS: u64 = 1000;

/// Per session: whether a read is scheduled, the provider its limits follow, and its last live read.
#[derive(Default)]
pub struct Reads {
    sessions: BTreeMap<SessionKey, SessionReads>,
}

#[derive(Default)]
struct SessionReads {
    scheduled: bool,
    watched: bool,
    provider: Option<String>,
    live: Option<(Instant, LastRead)>,
    /// The open items the tracker last said this item blocks: kept while a read fails.
    blocking: Option<(TrackerItemId, Vec<TrackerItem>)>,
    /// Writes through the tracker or forge so far: a read stores its live answer only when none came since it began,
    /// so a read already running when a write lands can't put the old answer back.
    writes: u64,
    /// The resend scheduled for the earliest reset of the limits sent, so a window past it reads as reset: its
    /// generation, a newer one replacing it.
    reset_timer: u64,
    /// The files watched while some app watches the session.
    watch: Option<ContextWatch>,
    /// The last send built and the last sent, by the number each took before reading: an older build is never sent
    /// over a newer one.
    built: u64,
    sent: u64,
    /// When a live read met a tool's report too young to correct (`Keeping::Held`), when the latest such hold ends (Unix
    /// ms): a read then decides, so a report whose write never landed doesn't stay until the session's next event.
    recheck_at: Option<u64>,
}

impl SessionReads {
    /// The session asked for its context: says whether a read is to be scheduled. Nobody watching stops everything:
    /// no read, the reset timer's generation moves on (a pending one finds itself stale), and the next watcher gets
    /// fresh live facts.
    fn wanted(&mut self, wanted: ContextWanted) -> bool {
        self.watched = wanted.watched;
        self.provider = wanted.provider;
        match wanted.watched {
            false => {
                self.live = None;
                self.watch = None;
                self.reset_timer += 1;
                false
            }
            true => self.schedule(),
        }
    }

    /// Whether a read is to be scheduled now: one at a time.
    fn schedule(&mut self) -> bool {
        !std::mem::replace(&mut self.scheduled, true)
    }

    /// A write through the tracker or forge: their last answer is stale, and a read already running mustn't keep it.
    fn written(&mut self) {
        self.live = None;
        self.writes += 1;
    }

    /// A write through MCP server `server`, the project's tracker and forge going through `servers`: when it's one of
    /// them and an app watches, their answer is dropped. Says whether a read is to be scheduled.
    fn write_through(&mut self, server: &str, servers: &[String]) -> bool {
        if !self.watched || !servers.iter().any(|s| s == server) {
            return false;
        }
        self.written();
        self.schedule()
    }

    /// What a live read said `item` blocks; `None` when that couldn't be read, which keeps the last answer.
    fn blocks(&mut self, item: Option<&TrackerItemId>, read: Option<Vec<TrackerItem>>) {
        if let (Some(item), Some(read)) = (item, read) {
            self.blocking = Some((item.clone(), read));
        }
    }

    /// The live read to reuse for `items` and `pulls`: one younger than [`LIVE_FOR`] that read every one of them, and asked
    /// what `blocker` blocks.
    fn reusable(
        &self,
        items: &[TrackerItemId],
        pulls: &[PullKey],
        blocker: Option<&TrackerItemId>,
    ) -> Option<LastRead> {
        self.live
            .as_ref()
            .filter(|(at, live)| {
                at.elapsed() < LIVE_FOR
                    && items.iter().all(|i| live.items_read.contains(i))
                    && pulls.iter().all(|p| live.pull_requests_read.contains(p))
                    && blocker.is_none_or(|b| live.blocker_read.as_ref() == Some(b))
            })
            .map(|(_, live)| live.clone())
    }

    /// Whether a reset timer of `generation` still applies when it fires.
    fn timer_current(&self, generation: u64) -> bool {
        self.watched && self.reset_timer == generation
    }

    /// A live read was held until `until`: whether to set a recheck for it (none is set for that time or later).
    fn hold(&mut self, until: u64) -> bool {
        if self.recheck_at.is_some_and(|set| set >= until) {
            return false;
        }
        self.recheck_at = Some(until);
        true
    }

    /// The recheck for `until` is due: whether to read now. A later hold took it over; nobody watching reads nothing.
    fn recheck_due(&mut self, until: u64) -> bool {
        if self.recheck_at != Some(until) {
            return false;
        }
        self.recheck_at = None;
        self.watched && self.schedule()
    }
}

/// A session's last live read of the tracker and forge: what it found is in the relations; this is what it covered,
/// what failed, and when.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct LastRead {
    /// The items and pull requests it asked about: a list with one it didn't is read again.
    items_read: Vec<TrackerItemId>,
    pull_requests_read: Vec<PullKey>,
    /// The item it asked what it blocks.
    blocker_read: Option<TrackerItemId>,
    problems: Vec<Problem>,
    /// Unix ms.
    pub at: u64,
}

impl Daemon {
    /// A session asked for its context.
    pub(super) fn context_wanted(self: &Arc<Self>, key: SessionKey, wanted: ContextWanted) {
        let watched = wanted.watched;
        let (schedule, unwatched_files) = {
            let mut reads = lock(&self.context_reads);
            let entry = reads.sessions.entry(key).or_default();
            let schedule = entry.wanted(wanted);
            (schedule, watched && entry.watch.is_none())
        };
        if unwatched_files {
            self.watch_context_files(key);
        }
        self.send_limits(key);
        if watched {
            // What's kept, at once: the live read follows.
            let daemon = self.clone();
            tokio::spawn(async move { daemon.send_kept(key).await });
        }
        if schedule {
            self.schedule_read(key);
        }
    }

    /// Starts watching the files a session's facts come from: its checkout's Git state. A watch that can't start leaves
    /// the session to its other events.
    fn watch_context_files(self: &Arc<Self>, key: SessionKey) {
        let Some(record) = self.records.get(key) else { return };
        let Ok(place) = self.record_place(&record) else { return };
        let workspace = place.checkout().to_path_buf();
        let daemon = Arc::downgrade(self);
        // notify calls back on its own thread, outside the runtime: the read is scheduled through the runtime's handle.
        let runtime = tokio::runtime::Handle::current();
        let watch = ContextWatch::start(&workspace, move || {
            let daemon = daemon.clone();
            runtime.spawn(async move {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.context_files_changed(key);
                }
            });
        });
        match watch {
            Ok(watch) => {
                let mut reads = lock(&self.context_reads);
                if let Some(entry) = reads.sessions.get_mut(&key).filter(|e| e.watched) {
                    entry.watch = Some(watch);
                }
            }
            Err(e) => crate::debug!("context of {}: can't watch its files: {e}", workspace.display()),
        }
    }

    /// A session ended: its reads go.
    pub(super) fn context_ended(&self, key: SessionKey) {
        lock(&self.context_reads).sessions.remove(&key);
    }

    /// A call through MCP server `server` that may have changed something succeeded in the session. When it's the
    /// project's tracker or forge server and an app watches, their answer is dropped and the facts are read again.
    /// A tracker that takes writes gets the Statuses it's owed too, watched or not.
    pub fn context_changed(self: &Arc<Self>, key: SessionKey, server: String) {
        let Some(record) = self.records.get(key) else { return };
        let Ok(workspace) = self.record_place(&record) else {
            return;
        };
        let watched = lock(&self.context_reads).sessions.get(&key).is_some_and(|r| r.watched);
        if !watched && !self.owes_statuses(&record.project) {
            return;
        }
        // The servers come from the project's configuration on disk: off the async runtime, then back on it to read.
        let daemon = self.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let servers = {
                let config = daemon.config();
                let reads = daemon.tracker_reads();
                let context = daemon.tracker_context(&config, &reads);
                crate::tracker::role_servers(&context, &workspace)
                    .map_err(|e| crate::debug!("context of {}: servers: {e}", workspace.checkout().display()))
                    .unwrap_or_default()
            };
            let schedule = {
                let mut reads = lock(&daemon.context_reads);
                match reads.sessions.get_mut(&key) {
                    Some(entry) => entry.write_through(&server, &servers),
                    None => false,
                }
            };
            let _runtime = runtime.enter();
            if servers.contains(&server) {
                daemon.publish_statuses(&record.project, super::status_publishing::Owed::Any);
            }
            if schedule {
                daemon.schedule_read(key);
            }
        });
    }

    /// The user answered what `source`'s files propose: what its sessions last heard from the tracker and forge, a refusal for
    /// want of the answer, is dropped, and read again.
    pub(super) fn context_answered(self: &Arc<Self>, source: &std::path::Path) {
        for (key, entry) in &mut lock(&self.context_reads).sessions {
            if self.records.get(*key).is_some_and(|record| record.project == source) {
                entry.written();
            }
        }
        self.context_relations_changed(source);
    }

    /// A relation was recorded in `source`: every watched session there gets what's kept at once, then reads its facts
    /// again.
    pub(super) fn context_relations_changed(self: &Arc<Self>, source: &std::path::Path) {
        let watched: Vec<SessionKey> = lock(&self.context_reads)
            .sessions
            .iter()
            .filter(|(_, r)| r.watched)
            .map(|(k, _)| *k)
            .collect();
        for key in watched {
            if self.records.get(key).is_some_and(|record| record.project == source) {
                let daemon = self.clone();
                tokio::spawn(async move { daemon.send_kept(key).await });
                self.context_files_changed(key);
            }
        }
    }

    /// A watched file changed, or a relation was recorded: the session's facts are read again.
    fn context_files_changed(self: &Arc<Self>, key: SessionKey) {
        let schedule = {
            let mut reads = lock(&self.context_reads);
            match reads.sessions.get_mut(&key) {
                Some(entry) if entry.watched => entry.schedule(),
                Some(_) | None => false,
            }
        };
        if schedule {
            self.schedule_read(key);
        }
    }

    /// Reads the session's facts after the debounce.
    fn schedule_read(self: &Arc<Self>, key: SessionKey) {
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            daemon.read_context(key).await;
        });
    }

    /// `[workspace.runs.verbs]` changed: every live session picks its next runs' verbs from these.
    pub(super) fn verbs_changed(self: &Arc<Self>, verbs: &crate::session::runs::Verbs) {
        for session in lock(&self.sessions).values() {
            let _ = session.tx.send(SessionCmd::Verbs(verbs.clone()));
        }
    }

    /// the widgets' `zones` changed: every live session zones its context window by the new thresholds, and every watched one
    /// gets its limits zoned again.
    pub(super) fn zones_changed(self: &Arc<Self>, zones: crate::config::ZonesConfig) {
        for session in lock(&self.sessions).values() {
            let _ = session.tx.send(SessionCmd::WindowZones(zones.context));
        }
        let watched: Vec<SessionKey> = lock(&self.context_reads)
            .sessions
            .iter()
            .filter(|(_, r)| r.watched)
            .map(|(k, _)| *k)
            .collect();
        for session in watched {
            self.send_limits(session);
        }
    }

    /// A session's report of its account's limits: kept, and every watched session of that account gets them.
    pub(super) fn limits_reported(self: &Arc<Self>, key: SessionKey, report: crate::session::limits::Report) {
        let changed = lock(&self.limits).report(key, report);
        if changed {
            let watched: Vec<SessionKey> = lock(&self.context_reads)
                .sessions
                .iter()
                .filter(|(_, r)| r.watched)
                .map(|(k, _)| *k)
                .collect();
            for session in watched {
                self.send_limits(session);
            }
        }
    }

    /// Sends a session the limits its Limits widget shows now, and, while it's watched, again when the earliest window it
    /// shows in use passes its reset time, so that window then reads as reset.
    fn send_limits(self: &Arc<Self>, key: SessionKey) {
        let (provider, watched) = lock(&self.context_reads)
            .sessions
            .get(&key)
            .map_or((None, false), |r| (r.provider.clone(), r.watched));
        let config = self.config();
        let home = config.paths.home.clone();
        let zones = config.zones.limits;
        let now = crate::session::now_ms();
        let limits = provider.and_then(|provider| {
            let store = lock(&self.limits);
            let (kept, scope) = store.for_session(key, &provider)?;
            Some(LimitsUse {
                provider: kept.report.provider.clone(),
                five_hour: kept.report.five_hour.map(|w| w.at(now, zones)),
                weekly: kept.report.weekly.map(|w| w.at(now, zones)),
                at: kept.report.at,
                from_session: kept.session,
                scope: scope.map(|s| s.label(&home)),
            })
        });
        let next_reset = limits.as_ref().and_then(|box_| {
            [&box_.five_hour, &box_.weekly]
                .into_iter()
                .flatten()
                .filter_map(|window| match window {
                    crate::session::limits::WindowNow::Used { resets_at, .. } => *resets_at,
                    crate::session::limits::WindowNow::Reset { .. } => None,
                })
                .min()
        });
        if let Some(handle) = self.session(key) {
            let _ = handle.tx.send(SessionCmd::ContextLimits(limits));
        }
        if let (true, Some(reset)) = (watched, next_reset) {
            let generation = {
                let mut reads = lock(&self.context_reads);
                let Some(entry) = reads.sessions.get_mut(&key) else {
                    return;
                };
                entry.reset_timer += 1;
                entry.reset_timer
            };
            let wait = Duration::from_millis(reset.saturating_mul(1000).saturating_sub(now) + 1000);
            let daemon = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let current = lock(&daemon.context_reads)
                    .sessions
                    .get(&key)
                    .is_some_and(|r| r.timer_current(generation));
                if current {
                    daemon.send_limits(key);
                }
            });
        }
    }

    /// Reads a session's facts and hands them to it: what's kept first, then the live read's answer.
    async fn read_context(self: Arc<Self>, key: SessionKey) {
        let watched = {
            let mut reads = lock(&self.context_reads);
            let Some(entry) = reads.sessions.get_mut(&key) else {
                return;
            };
            entry.scheduled = false;
            entry.watched
        };
        if !watched {
            return;
        }
        let Some(local) = self.read_local(key).await else {
            return;
        };
        let (items, pulls) = local.live_scope();
        let blocker = local.current.as_ref().map(|item| &item.id);
        // The last read when it covered every listed item and PR; otherwise a new one, kept only when no write came
        // during it.
        let (cached, writes) = {
            let reads = lock(&self.context_reads);
            let entry = reads.sessions.get(&key);
            (
                entry.and_then(|e| e.reusable(&items, &pulls, blocker)),
                entry.map_or(0, |e| e.writes),
            )
        };
        let read_now = match cached {
            Some(_) => false,
            None => {
                let mut read = self.read_live(&local.place, &items, &pulls, blocker).await;
                let blocking = read.live.blocking.take();
                if let Some(item) = local
                    .current
                    .as_ref()
                    .filter(|item| read.live.missing.contains(&item.id))
                {
                    read.last.problems.push(Problem {
                        role: crate::tracker::ListedRole::Tracker,
                        during: During::Read,
                        message: format!("{} isn't there any more, or can't be seen", item.id),
                    });
                }
                let current = lock(&self.context_reads)
                    .sessions
                    .get(&key)
                    .is_some_and(|e| e.writes == writes);
                // A write through the tracker or forge landed while it ran: its answer may be older than the write.
                let held = match current {
                    true => self.keep_read(&local, read.live, read.last.at),
                    false => None,
                };
                // Someone may have finished an item, or merged a pull request.
                self.statuses_moved(&local.source);
                {
                    let mut reads = lock(&self.context_reads);
                    if let Some(entry) = reads.sessions.get_mut(&key).filter(|e| e.writes == writes) {
                        entry.blocks(blocker, blocking);
                        // A held answer isn't reused: the read when the hold ends must ask again.
                        entry.live = match held {
                            Some(_) => None,
                            None => Some((Instant::now(), read.last)),
                        };
                    }
                }
                if let Some(until) = held {
                    self.recheck_at(key, until);
                }
                true
            }
        };
        // What's kept now, the read's answer included.
        match read_now {
            true => self.send_kept(key).await,
            false => self.send_facts(key, local),
        }
    }

    /// Sends a session its widgets' context from what's kept (the relations and Git), with no live read: at once when a watcher
    /// comes or a relation is recorded, and after a live read kept its answer.
    async fn send_kept(self: &Arc<Self>, key: SessionKey) {
        if let Some(local) = self.read_local(key).await {
            self.send_facts(key, local);
        }
    }

    /// Reads what's kept about a session off the async runtime: its items and their relations, Git, and the tracker's
    /// names. Numbered before it reads, so a send built from an older read never replaces a newer one.
    async fn read_local(self: &Arc<Self>, key: SessionKey) -> Option<Local> {
        let (sequence, blocking) = {
            let mut reads = lock(&self.context_reads);
            let entry = reads.sessions.get_mut(&key)?;
            entry.built += 1;
            (entry.built, entry.blocking.clone())
        };
        let record = self.records.get(key)?;
        // Another project's checkout in the session's folder says nothing about the session.
        let place = self.record_place(&record).ok()?;
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || {
            let source = record.project.clone();
            let workspace = place.checkout().to_path_buf();
            let taken = daemon.session_tracker_items(&source, key);
            let (local_title, local_work) = match daemon.session_local_work(&source, key) {
                Some(local) => (Some(local.title), Some(local.work)),
                None => (None, None),
            };
            let current = match &local_title {
                Some(_) => None,
                None => taken
                    .last()
                    .map(|taken| taken.item.item.clone())
                    .or_else(|| record.item.clone()),
            };
            let work = match local_work {
                Some(work) => Some(work),
                None => current.as_ref().and_then(|item| daemon.work(&source, &item.id)),
            };
            let kept = current.as_ref().and_then(|item| daemon.kept_tracker_item(&item.id));
            let base = daemon.worker_base(&workspace, &source);
            let branch = crate::project::diff::branch(&workspace);
            let diff = base.as_deref().and_then(|base| {
                crate::project::diff::read(&workspace, base)
                    .map_err(|e| crate::debug!("context of {}: diff: {e}", workspace.display()))
                    .ok()
            });
            // The tracker's answer for an earlier item says nothing about this one.
            let read = blocking
                .filter(|(blocker, _)| current.as_ref().is_some_and(|item| item.id == *blocker))
                .map(|(_, items)| items)
                .unwrap_or_default();
            let blocks = daemon.blocks(&source, key, current.as_ref().map(|item| &item.id), &read);
            let open = daemon.open_sessions(
                key,
                work.iter()
                    .flat_map(|work| {
                        work.blocked_by
                            .iter()
                            .chain(work.children.iter().map(|child| &child.link))
                    })
                    .chain(taken.iter().map(|taken| &taken.link))
                    .chain(&blocks),
            );
            Local {
                sequence,
                source,
                place,
                current,
                local_title,
                kept,
                work,
                taken,
                branch,
                base,
                diff,
                blocks,
                open,
            }
        })
        .await
        .ok()
    }

    /// Builds the widgets' facts from `local` and hands them to the session, unless a newer build was sent already.
    fn send_facts(&self, key: SessionKey, local: Local) {
        let problems = {
            let mut reads = lock(&self.context_reads);
            let Some(entry) = reads.sessions.get_mut(&key) else {
                return;
            };
            if local.sequence <= entry.sent {
                return;
            }
            entry.sent = local.sequence;
            entry
                .live
                .as_ref()
                .map(|(_, last)| last.problems.clone())
                .unwrap_or_default()
        };
        let facts = local.facts(problems);
        if let Some(handle) = self.session(key) {
            let _ = handle.tx.send(SessionCmd::ContextFacts(Box::new(facts)));
        }
    }

    /// Reads the tracker and forge for `items`, `pulls`, and what `blocker` blocks, as the session's workspace reaches them.
    pub(super) async fn read_live(
        &self,
        workspace: &CheckoutPlace,
        items: &[TrackerItemId],
        pulls: &[PullKey],
        blocker: Option<&TrackerItemId>,
    ) -> LiveRead {
        let at = crate::session::now_ms();
        let covered = LastRead {
            items_read: items.to_vec(),
            pull_requests_read: pulls.to_vec(),
            blocker_read: blocker.cloned(),
            problems: Vec::new(),
            at,
        };
        if items.is_empty() && pulls.is_empty() {
            return LiveRead {
                live: crate::tracker::live::Live::default(),
                last: covered,
            };
        }
        let config = self.config();
        let reads = self.tracker_reads();
        let context = self.tracker_context(&config, &reads);
        let read = crate::tracker::live::read(&context, workspace, items, pulls, blocker).await;
        for (role, message) in &read.problems {
            crate::log!("context of {}: {role:?}: {message}", workspace.checkout().display());
        }
        LiveRead {
            last: LastRead {
                pull_requests_read: covered_pulls(pulls, &read),
                problems: read
                    .problems
                    .iter()
                    .map(|(role, message)| Problem {
                        role: *role,
                        during: During::Read,
                        message: message.clone(),
                    })
                    .collect(),
                ..covered
            },
            live: read,
        }
    }

    /// Keeps what a live read found: each item's facts and Status, its part PRs (the ones the relations don't
    /// have become its Task's parts), and each recorded pull request's state and checks. A role that failed found
    /// nothing, so what's kept stays.
    fn keep_read(self: &Arc<Self>, local: &Local, live: crate::tracker::live::Live, at: u64) -> Option<u64> {
        let mut held = None;
        for (item, parts) in &live.parts {
            held = held.max(self.parts_read(&local.source, item, parts, at));
        }
        for (id, state) in live.items {
            let Some(item) = local.known_item(&id) else { continue };
            let facts = TrackerItem {
                url: state.url.or(item.url),
                ..item
            };
            held = held.max(self.tracker_item_read(&local.source, &facts, state.status, at));
        }
        if let Some((repository, pulls)) = live.pulls {
            held = held.max(self.pull_requests_read(
                &repository,
                pulls.into_iter().map(|p| (p.number, p.state, p.checks)),
                at,
            ));
        }
        held
    }

    /// A live read was held by a tool's report until `until` (Unix ms): reads again just after, while the session is
    /// watched. One pending recheck per session, the latest hold's; a recheck already set for later covers this one.
    fn recheck_at(self: &Arc<Self>, key: SessionKey, until: u64) {
        let set = lock(&self.context_reads)
            .sessions
            .get_mut(&key)
            .is_some_and(|entry| entry.hold(until));
        if !set {
            return;
        }
        let wait = Duration::from_millis(until.saturating_sub(crate::session::now_ms()) + RECHECK_MARGIN_MS);
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let schedule = lock(&daemon.context_reads)
                .sessions
                .get_mut(&key)
                .is_some_and(|entry| entry.recheck_due(until));
            if schedule {
                daemon.schedule_read(key);
            }
        });
    }

    /// A checkout's base: a worker's recorded base, else the source's default branch.
    fn worker_base(&self, workspace: &std::path::Path, source: &std::path::Path) -> Option<String> {
        match self.worker_info(workspace) {
            Ok(info) => Some(info.base.branch().to_string()),
            Err(_) => crate::project::diff::default_branch(source),
        }
    }
}

/// A pull request by its repository, server included, and number: the number alone may be another one's by now.
type PullKey = (crate::relations::Repository, u64);

fn pull_key(pull: &RecordedPullRequest) -> PullKey {
    (pull.repository.clone(), pull.number)
}

/// The pull requests a live read covered: the ones it was asked about and the part PRs it found, each once.
fn covered_pulls(asked: &[PullKey], live: &crate::tracker::live::Live) -> Vec<PullKey> {
    let mut pulls = asked.to_vec();
    for pull in live.found_pulls() {
        if !pulls.contains(&pull) {
            pulls.push(pull);
        }
    }
    pulls
}

/// A live read: what the tracker and forge answered, and what it covered.
pub(super) struct LiveRead {
    pub live: crate::tracker::live::Live,
    pub last: LastRead,
}

/// What's kept about a session, read for one send: its current item and what the relations say about it, the items it
/// took up, its checkout's branch and base, its diff, and what its rows link to.
struct Local {
    sequence: u64,
    /// The session's source checkout, whose relations these are.
    source: std::path::PathBuf,
    place: CheckoutPlace,
    current: Option<TrackerItem>,
    /// The title of the local Task it works on, in place of a current item; `work` is then that Task's.
    local_title: Option<String>,
    kept: Option<TrackerItemView>,
    work: Option<WorkRecord>,
    taken: Vec<SessionTrackerItem>,
    branch: Option<String>,
    base: Option<String>,
    diff: Option<crate::project::diff::Diff>,
    /// What waits for its work.
    blocks: Vec<LinkedRecord>,
    /// The sessions its rows open.
    open: OpenSessions,
}

impl Local {
    /// What the live read covers: the current item and its children, and the current item's own pull requests and
    /// each child's latest.
    fn live_scope(&self) -> (Vec<TrackerItemId>, Vec<PullKey>) {
        let mut items: Vec<TrackerItemId> = self.current.iter().map(|item| item.id.clone()).collect();
        let mut pulls = Vec::new();
        if let Some(work) = &self.work {
            pulls.extend(work.pull_requests.iter().map(pull_key));
            for child in &work.children {
                items.push(child.item.item.id.clone());
                pulls.extend(child.pull_request.iter().map(pull_key));
            }
        }
        (items, pulls)
    }

    /// The facts as the relations name the item `id`: the current item or one of its children.
    fn known_item(&self, id: &TrackerItemId) -> Option<TrackerItem> {
        let current = self.current.iter().filter(|item| &item.id == id).cloned();
        let children = self
            .work
            .iter()
            .flat_map(|work| &work.children)
            .filter(|child| &child.item.item.id == id)
            .map(|child| child.item.item.clone());
        current.chain(children).next()
    }

    fn facts(mut self, mut problems: Vec<Problem>) -> Facts {
        if let Some(problem) = self.work.as_ref().and_then(|work| work.unpublished.as_ref()) {
            problems.push(Problem {
                role: crate::tracker::ListedRole::Tracker,
                during: During::Write,
                message: problem.clone(),
            });
        }
        let checked_at = checked_at(self.kept.as_ref(), self.work.as_ref());
        // Work is read after the session's items, so it can already include a new part. Use that same
        // PR list for both rows, including when the current item came from the session's creation record.
        if let (Some(item), Some(work)) = (&self.current, &mut self.work) {
            let pull_requests = std::mem::take(&mut work.pull_requests);
            match self.taken.last_mut() {
                Some(last) => last.pull_requests = pull_requests,
                None => self.taken.push(SessionTrackerItem {
                    status: work.status.clone(),
                    // The current item: its row links to its page alone.
                    link: LinkedRecord {
                        item: Some(item.id.clone()),
                        reference: item.reference.clone(),
                        title: item.title.clone(),
                        url: item.url.clone(),
                        sessions: Vec::new(),
                        stage: None,
                    },
                    item: self.kept.clone().unwrap_or_else(|| TrackerItemView {
                        item: item.clone(),
                        status: None,
                    }),
                    pull_requests,
                    changed_at: None,
                }),
            }
        }
        let open = &self.open;
        let (mut current, history) = match self.local_title {
            Some(title) => local_rows(title, self.work.unwrap_or_default(), &self.taken, open),
            None => {
                let (inline, history) = work_rows(&self.taken, open);
                let current = self
                    .current
                    .map(|item| current_item(&item, self.kept, self.work, inline, open));
                (current, history)
            }
        };
        if let Some(current) = &mut current {
            current.blocks = self.blocks.iter().map(|record| open.link(record)).collect();
        }
        let branch = branch_row(self.branch, self.base);
        let work = match (&current, &branch) {
            (None, None) => None,
            (Some(_), _) | (None, Some(_)) => Some(Work {
                current,
                branch,
                history,
            }),
        };
        Facts {
            work,
            // Nothing would ship: no Diff widget.
            diff: self.diff.filter(|d| d.files > 0),
            checked_at,
            problems,
        }
    }
}

/// When the tracker or forge last confirmed what the current item shows: the newest read among its Status and its own pull requests' state and checks. None while only intents are kept.
fn checked_at(kept: Option<&TrackerItemView>, work: Option<&WorkRecord>) -> Option<u64> {
    fn read<T>(kept: Option<&Kept<T>>) -> Option<u64> {
        kept.and_then(|kept| match kept.source {
            Source::Read => Some(kept.at),
            Source::Intent { .. } => None,
        })
    }
    let item = kept.into_iter().map(|view| read(view.status.as_ref()));
    let pulls = work
        .into_iter()
        .flat_map(|work| &work.pull_requests)
        .flat_map(|pull| [read(pull.state.as_ref()), read(pull.checks.as_ref())]);
    item.chain(pulls).flatten().max()
}

fn pull_request(pull: RecordedPullRequest) -> PullRequest {
    PullRequest {
        number: pull.number,
        url: pull.url,
        state: pull.state.map(|kept| kept.value),
        checks: pull.checks.and_then(|kept| kept.value),
    }
}

/// Whether a Status is finished: Done or Canceled. None while it isn't (or isn't known, or isn't mapped).
fn finished(status: Option<&TrackerItemStatus>) -> Option<Lifecycle> {
    match status {
        Some(TrackerItemStatus::Lifecycle {
            lifecycle: lifecycle @ (Lifecycle::Done | Lifecycle::Canceled),
        }) => Some(*lifecycle),
        Some(TrackerItemStatus::Lifecycle {
            lifecycle: Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview,
        })
        | Some(TrackerItemStatus::Unmapped { .. })
        | None => None,
    }
}

/// The current item in full: its plan, its inline PR, what blocks it, and a parent's children with their latest pull request.
fn current_item(
    item: &TrackerItem,
    kept: Option<TrackerItemView>,
    record: Option<WorkRecord>,
    inline: Option<PullRequest>,
    open: &OpenSessions,
) -> CurrentItem {
    let url = match kept {
        Some(view) => view.item.url,
        None => item.url.clone(),
    };
    let record = record.unwrap_or_default();
    CurrentItem {
        item: WorkItem {
            reference: item.reference.clone(),
            title: item.title.clone(),
            url,
        },
        blocked_by: record.blocked_by.iter().map(|record| open.link(record)).collect(),
        blocks: Vec::new(),
        plan: record.plan,
        pull_request: inline,
        children: record
            .children
            .into_iter()
            .map(|child| WorkChild {
                work: open.link(&child.link),
                progress: match finished(child.status.as_ref()) {
                    Some(Lifecycle::Done) => ChildProgress::Done,
                    Some(Lifecycle::Canceled) => ChildProgress::Canceled,
                    Some(Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview) | None => {
                        ChildProgress::Open
                    }
                },
                pull_request: child.pull_request.map(pull_request),
            })
            .collect(),
    }
}

/// A local Task as the current item, by its title alone, and History after the items the session took up before it. Its
/// pull requests show as an item's do: a single one inline, a group in History.
fn local_rows(
    title: String,
    work: WorkRecord,
    taken: &[SessionTrackerItem],
    open: &OpenSessions,
) -> (Option<CurrentItem>, Option<WorkHistory>) {
    let mut pulls: Vec<PullRequest> = work.pull_requests.iter().cloned().map(pull_request).collect();
    let inline = match work.pull_requests.as_slice() {
        [pull] if pull.part.is_none() => pulls.pop(),
        [] | [_] | [_, _, ..] => None,
    };
    let history = (!taken.is_empty() || !pulls.is_empty()).then(|| {
        let mut history = match taken {
            [] => WorkHistory {
                items: Vec::new(),
                tasks: 0,
                pull_requests: 0,
            },
            [_, ..] => work_history(taken, open),
        };
        // The local Task is the current one now, whatever the last item's work came to.
        if let Some(last) = history.items.last_mut()
            && last.state == HistoryState::Current
        {
            last.state = HistoryState::Open;
        }
        history.tasks += 1;
        history.pull_requests += work.pull_requests.len();
        history.items.push(HistoryItem {
            work: LinkedWork {
                reference: None,
                title: title.clone(),
                url: None,
                session: None,
                stage: None,
            },
            pull_requests: match &inline {
                Some(pull) => vec![pull.clone()],
                None => pulls,
            },
            state: HistoryState::Current,
        });
        history
    });
    let current = CurrentItem {
        item: WorkItem {
            reference: None,
            title,
            url: None,
        },
        blocked_by: work.blocked_by.iter().map(|record| open.link(record)).collect(),
        blocks: Vec::new(),
        plan: None,
        pull_request: inline,
        children: Vec::new(),
    };
    (Some(current), history)
}

/// A single ordinary PR stays inline. History lists all session items when there are several, or when
/// the current item's PRs form a group (including the first part before a second PR is recorded).
fn work_rows(taken: &[SessionTrackerItem], open: &OpenSessions) -> (Option<PullRequest>, Option<WorkHistory>) {
    let Some((current, earlier)) = taken.split_last() else {
        return (None, None);
    };
    let inline = match current.pull_requests.as_slice() {
        [] => None,
        [pull] if pull.part.is_none() => Some(pull_request(pull.clone())),
        [_] | [_, _, ..] => return (None, Some(work_history(taken, open))),
    };
    let history = (!earlier.is_empty()).then(|| work_history(taken, open));
    (inline, history)
}

/// Work › History counts each item and PR once, even if taken up again.
fn work_history(taken: &[SessionTrackerItem], open: &OpenSessions) -> WorkHistory {
    let last = taken.len() - 1;
    let mut items_seen: Vec<&TrackerItemId> = Vec::new();
    let mut pulls_seen: Vec<(&crate::relations::Repository, u64)> = Vec::new();
    for taken in taken {
        if !items_seen.contains(&&taken.item.item.id) {
            items_seen.push(&taken.item.item.id);
        }
        for pull in &taken.pull_requests {
            if !pulls_seen.contains(&(&pull.repository, pull.number)) {
                pulls_seen.push((&pull.repository, pull.number));
            }
        }
    }
    let items = taken
        .iter()
        .enumerate()
        .map(|(index, taken)| {
            // Finished is finished, the current item too: `Now` marks only work still going on.
            let state = match (index == last, finished(taken.status.as_ref())) {
                (_, Some(Lifecycle::Done | Lifecycle::Canceled)) => HistoryState::Finished {
                    changed_at: taken.changed_at,
                },
                (
                    true,
                    None | Some(Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview),
                ) => HistoryState::Current,
                (
                    false,
                    None | Some(Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview),
                ) => HistoryState::Open,
            };
            HistoryItem {
                work: open.link(&taken.link),
                pull_requests: taken.pull_requests.iter().cloned().map(pull_request).collect(),
                state,
            }
        })
        .collect();
    WorkHistory {
        items,
        tasks: items_seen.len(),
        pull_requests: pulls_seen.len(),
    }
}

/// The files a watched session's facts come from, watched while some app watches it: the checkout's Git state (`HEAD`
/// and `index` in its Git directory, `refs/` and `packed-refs` in the common one, from `git rev-parse`, so a linked
/// worktree is watched where its files are). Git's lock files are left out, so the daemon's own Git reads never set it
/// off; its objects and logs aren't watched. The work relations aren't files: recording one reads again
/// (`Daemon::relations_changed`). Dropping it stops the watch.
struct ContextWatch {
    _watcher: notify::RecommendedWatcher,
}

impl ContextWatch {
    fn start(checkout: &std::path::Path, changed: impl Fn() + Send + 'static) -> Result<Self, String> {
        use notify::{RecursiveMode, Watcher};
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(event) = event
                && event.paths.iter().any(|path| relevant(path))
            {
                changed();
            }
        })
        .map_err(|e| e.to_string())?;
        let (git_dir, common_dir) = crate::project::diff::git_dirs(checkout).ok_or("no Git directory to watch")?;
        // The Git directory itself, not recursively: HEAD and the index change there. Refs in the common one.
        watcher
            .watch(&git_dir, RecursiveMode::NonRecursive)
            .map_err(|e| e.to_string())?;
        if common_dir != git_dir {
            watcher
                .watch(&common_dir, RecursiveMode::NonRecursive)
                .map_err(|e| e.to_string())?;
        }
        let refs = common_dir.join("refs");
        if refs.exists() {
            watcher
                .watch(&refs, RecursiveMode::Recursive)
                .map_err(|e| e.to_string())?;
        }
        Ok(Self { _watcher: watcher })
    }
}

/// Whether a changed path is one a session's facts follow: Git's `HEAD`, `MERGE_HEAD` (a merge began or ended), `index`,
/// refs, and `packed-refs`. Lock files (Git's `index.lock`, a ref's `.lock`) never count.
fn relevant(path: &std::path::Path) -> bool {
    if path.extension().is_some_and(|ext| ext == "lock") {
        return false;
    }
    match path.file_name().and_then(|name| name.to_str()) {
        Some("HEAD" | "MERGE_HEAD" | "index" | "packed-refs") => true,
        Some(_) | None => path.to_string_lossy().contains("/refs/"),
    }
}

/// The branch row: a working branch flowing into its base, or the base itself when the checkout is on it (a worker back
/// on `main` after shipping) or on a detached HEAD. None only when there's no base.
fn branch_row(branch: Option<String>, base: Option<String>) -> Option<BranchRow> {
    match (branch, base) {
        (Some(name), Some(target)) if name != target => Some(BranchRow::Working { name, target }),
        (Some(_) | None, Some(name)) => Some(BranchRow::Base { name }),
        (Some(_) | None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        relations::{ChildRecord, Repository, ShownStage},
        session::context::{Checks, PullState},
    };

    fn id(n: u64) -> TrackerItemId {
        format!("github:me/app#{n}").parse().unwrap()
    }

    fn pr(number: u64) -> PullKey {
        (Repository::try_from("me/app".to_string()).unwrap(), number)
    }

    fn answered() -> LastRead {
        LastRead {
            items_read: vec![id(514)],
            pull_requests_read: vec![pr(563)],
            blocker_read: Some(id(514)),
            problems: vec![],
            at: 1,
        }
    }

    fn kept<T>(value: T) -> Kept<T> {
        Kept {
            value,
            source: Source::Read,
            at: 1,
        }
    }

    fn intended<T>(value: T, at: u64) -> Kept<T> {
        Kept {
            value,
            source: Source::Intent { session: 1 },
            at,
        }
    }

    fn item(n: u64) -> TrackerItem {
        TrackerItem {
            id: id(n),
            reference: Some(format!("#{n}")),
            title: format!("Item {n}"),
            url: None,
        }
    }

    fn view(n: u64, lifecycle: Option<Lifecycle>) -> TrackerItemView {
        TrackerItemView {
            item: TrackerItem {
                url: Some(format!("https://github.com/me/app/issues/{n}")),
                ..item(n)
            },
            status: lifecycle.map(|lifecycle| kept(TrackerItemStatus::Lifecycle { lifecycle })),
        }
    }

    /// `item`'s work, as it stands.
    fn link(item: &TrackerItem, stage: Option<ShownStage>) -> LinkedRecord {
        LinkedRecord {
            item: Some(item.id.clone()),
            reference: item.reference.clone(),
            title: item.title.clone(),
            url: item.url.clone(),
            sessions: Vec::new(),
            stage,
        }
    }

    /// A child as far as `view` says.
    fn child(view: TrackerItemView, pull_request: Option<RecordedPullRequest>) -> ChildRecord {
        ChildRecord {
            status: view.status.as_ref().map(|kept| kept.value.clone()),
            link: link(&view.item, None),
            item: view,
            pull_request,
        }
    }

    fn pull(number: u64, state: PullState) -> RecordedPullRequest {
        RecordedPullRequest {
            repository: Repository::try_from("me/app".to_string()).unwrap(),
            number,
            url: format!("https://github.com/me/app/pull/{number}"),
            part: None,
            state: Some(kept(state)),
            checks: Some(kept(Some(Checks::Passing))),
        }
    }

    fn local(current: Option<TrackerItem>, taken: Vec<SessionTrackerItem>) -> Local {
        Local {
            sequence: 1,
            source: "/p/app".into(),
            place: CheckoutPlace::at(std::path::Path::new("/")).unwrap(),
            current,
            local_title: None,
            kept: None,
            work: None,
            taken,
            branch: Some("main".into()),
            base: Some("main".into()),
            diff: None,
            blocks: Vec::new(),
            open: OpenSessions::default(),
        }
    }

    /// The current item shows what's kept: its URL as last seen, its own PRs' state and checks, what blocks it and what it
    /// blocks, and a parent's children in plan order with their progress and latest PR. Nothing kept yet shows none.
    #[test]
    fn the_current_item_shows_what_is_kept() {
        let kept_view = view(514, Some(Lifecycle::InProgress));
        let record = WorkRecord {
            status: Some(TrackerItemStatus::Lifecycle {
                lifecycle: Lifecycle::InReview,
            }),
            unpublished: Some("no board".into()),
            blocked_by: vec![link(&item(2), Some(ShownStage::Implementing))],
            plan: Some("https://plan".into()),
            pull_requests: vec![pull(563, PullState::Open)],
            children: vec![
                child(view(1, Some(Lifecycle::Done)), Some(pull(570, PullState::Merged))),
                child(view(2, Some(Lifecycle::Canceled)), None),
                child(
                    TrackerItemView {
                        status: Some(kept(TrackerItemStatus::Unmapped { name: "Blocked".into() })),
                        ..view(3, None)
                    },
                    None,
                ),
                child(view(4, None), None),
            ],
        };
        let facts = Local {
            kept: Some(kept_view),
            work: Some(record),
            blocks: vec![link(&item(530), None)],
            ..local(Some(item(514)), vec![])
        }
        .facts(vec![]);
        assert_eq!(
            facts.problems.iter().map(|p| p.message.as_str()).collect::<Vec<_>>(),
            ["no board"]
        );
        let work = facts.work.unwrap();
        assert_eq!(work.history, None);
        let current = work.current.unwrap();
        assert_eq!(
            current.item.url.as_deref(),
            Some("https://github.com/me/app/issues/514")
        );
        assert_eq!(current.plan.as_deref(), Some("https://plan"));
        assert_eq!(current.blocked_by[0].stage, Some(ShownStage::Implementing));
        assert_eq!(current.blocks[0].reference.as_deref(), Some("#530"));
        let inline = current.pull_request.unwrap();
        assert_eq!(
            (inline.state, inline.checks),
            (Some(PullState::Open), Some(Checks::Passing))
        );
        let children: Vec<_> = current
            .children
            .iter()
            .map(|c| {
                (
                    c.work.reference.clone().unwrap(),
                    c.progress,
                    c.pull_request.as_ref().map(|p| p.number),
                )
            })
            .collect();
        assert_eq!(
            children,
            [
                ("#1".into(), ChildProgress::Done, Some(570)),
                ("#2".into(), ChildProgress::Canceled, None),
                ("#3".into(), ChildProgress::Open, None),
                ("#4".into(), ChildProgress::Open, None),
            ]
        );

        let nothing = current_item(&item(514), None, None, None, &OpenSessions::default());
        assert_eq!(nothing.item.url, None);
        assert!(nothing.pull_request.is_none() && nothing.children.is_empty());
    }

    /// A local Task is the current item by its title, with its PR inline; after an item the session took up before, it's
    /// the current one in History, and that item is open or finished as its Status says.
    #[test]
    fn a_local_task_is_the_current_item() {
        let work = |pulls| {
            Some(WorkRecord {
                pull_requests: pulls,
                ..WorkRecord::default()
            })
        };
        let alone = Local {
            local_title: Some("Tidy up".into()),
            work: work(vec![pull(8, PullState::Open)]),
            ..local(None, vec![])
        };
        assert_eq!(alone.live_scope(), (vec![], vec![pr(8)]), "its PR is read");
        let shown = alone.facts(vec![]).work.unwrap();
        let current = shown.current.unwrap();
        assert_eq!((current.item.title.as_str(), current.item.reference), ("Tidy up", None));
        assert_eq!(current.pull_request.map(|p| p.number), Some(8));
        assert_eq!(shown.history, None);

        let before = SessionTrackerItem {
            status: Some(TrackerItemStatus::Lifecycle {
                lifecycle: Lifecycle::InReview,
            }),
            link: link(&item(1), None),
            item: view(1, None),
            pull_requests: Vec::new(),
            changed_at: None,
        };
        let after = Local {
            local_title: Some("Tidy up".into()),
            work: work(vec![pull(8, PullState::Merged), pull(9, PullState::Open)]),
            ..local(None, vec![before])
        };
        let shown = after.facts(vec![]).work.unwrap();
        assert_eq!(shown.current.unwrap().pull_request, None, "a group goes in History");
        let history = shown.history.unwrap();
        assert_eq!((history.tasks, history.pull_requests), (2, 2));
        assert_eq!(history.items[0].state, HistoryState::Open);
        assert_eq!(history.items[1].state, HistoryState::Current);
        assert_eq!(history.items[1].pull_requests.len(), 2);
    }

    #[test]
    fn one_items_parts_and_multiple_pulls_go_only_in_history() {
        let first = RecordedPullRequest {
            part: Some(crate::relations::Part {
                order: 1,
                title: "First".into(),
            }),
            ..pull(4, PullState::Merged)
        };
        let taken = SessionTrackerItem {
            status: None,
            link: link(&item(1), None),
            item: view(1, None),
            pull_requests: vec![first.clone()],
            changed_at: None,
        };
        for (items, pulls) in [
            (vec![], vec![first]),
            (vec![taken], vec![pull(4, PullState::Merged), pull(5, PullState::Open)]),
        ] {
            let local = Local {
                work: Some(WorkRecord {
                    pull_requests: pulls.clone(),
                    ..WorkRecord::default()
                }),
                ..local(Some(item(1)), items)
            };
            let work = local.facts(vec![]).work.unwrap();
            assert_eq!(work.current.unwrap().pull_request, None);
            let history = work.history.unwrap();
            assert_eq!((history.tasks, history.pull_requests), (1, pulls.len()));
            assert_eq!(history.items.len(), 1);
            assert_eq!(history.items[0].state, HistoryState::Current);
            assert_eq!(
                history.items[0].pull_requests,
                pulls.into_iter().map(pull_request).collect::<Vec<_>>()
            );
        }
    }

    /// In History the last is current; an earlier one is open, or finished with when; each with its pull requests. The current one is `Now` while it's open; once it's
    /// finished it shows as finished, like the others. The same item taken up again appears again, but the counts take
    /// each item and each pull request once.
    #[test]
    fn work_history_lists_the_sessions_items_in_order() {
        let open = OpenSessions::default();
        let taken = |n, lifecycle: Option<Lifecycle>, pulls: Vec<RecordedPullRequest>, changed_at| SessionTrackerItem {
            status: lifecycle.map(|lifecycle| TrackerItemStatus::Lifecycle { lifecycle }),
            link: link(&view(n, None).item, None),
            item: view(n, None),
            pull_requests: pulls,
            changed_at,
        };
        assert_eq!(
            work_rows(&[taken(1, None, vec![], None)], &open),
            (None, None),
            "one item without PRs"
        );
        let parts = || vec![pull(4, PullState::Merged), pull(5, PullState::Merged)];
        let history = work_history(
            &[
                taken(1, Some(Lifecycle::Done), parts(), Some(50)),
                taken(2, Some(Lifecycle::InReview), vec![pull(6, PullState::Open)], Some(60)),
                taken(3, Some(Lifecycle::Canceled), vec![], Some(70)),
                taken(1, Some(Lifecycle::Done), parts(), Some(50)),
            ],
            &open,
        );
        assert_eq!((history.tasks, history.pull_requests), (3, 3), "#1 and its PRs once");
        let pulls: Vec<Vec<(u64, Option<PullState>)>> = history
            .items
            .iter()
            .map(|i| i.pull_requests.iter().map(|p| (p.number, p.state)).collect())
            .collect();
        assert_eq!(
            pulls,
            [
                vec![(4, Some(PullState::Merged)), (5, Some(PullState::Merged))],
                vec![(6, Some(PullState::Open))],
                vec![],
                vec![(4, Some(PullState::Merged)), (5, Some(PullState::Merged))],
            ]
        );
        let states: Vec<_> = history
            .items
            .iter()
            .map(|i| (i.work.reference.clone().unwrap(), i.state.clone()))
            .collect();
        assert_eq!(
            states,
            [
                ("#1".into(), HistoryState::Finished { changed_at: Some(50) }),
                ("#2".into(), HistoryState::Open),
                ("#3".into(), HistoryState::Finished { changed_at: Some(70) }),
                ("#1".into(), HistoryState::Finished { changed_at: Some(50) }),
            ]
        );
        assert_eq!(
            history.items[0].work.url.as_deref(),
            Some("https://github.com/me/app/issues/1"),
            "a click opens the issue"
        );
        // An open current item is `Now`, whatever its Status (an unread one too).
        for lifecycle in [Some(Lifecycle::InProgress), Some(Lifecycle::InReview), None] {
            let history = work_history(
                &[
                    taken(1, Some(Lifecycle::Done), vec![], Some(50)),
                    taken(2, lifecycle, vec![], None),
                ],
                &open,
            );
            assert_eq!(history.items[1].state, HistoryState::Current, "{lifecycle:?}");
        }
    }

    /// The Work widget comes with a current item or a branch row; with neither, none. The current item is what the facts
    /// were read for, History beside it.
    #[test]
    fn the_work_widget_needs_an_item_or_a_branch_row() {
        let taken = |n| SessionTrackerItem {
            status: None,
            link: link(&item(n), None),
            item: view(n, None),
            pull_requests: Vec::new(),
            changed_at: None,
        };
        let facts = local(Some(item(2)), vec![taken(1), taken(2)]).facts(vec![]);
        let work = facts.work.unwrap();
        assert_eq!(work.current.unwrap().item.reference.as_deref(), Some("#2"));
        assert_eq!(work.branch, Some(BranchRow::Base { name: "main".into() }));
        assert_eq!(work.history.unwrap().items.len(), 2);

        let base_only = local(None, vec![]).facts(vec![]).work.unwrap();
        assert_eq!((base_only.current, base_only.history), (None, None));
        assert_eq!(base_only.branch, Some(BranchRow::Base { name: "main".into() }));

        let nothing = Local {
            branch: None,
            base: None,
            ..local(None, vec![])
        };
        assert_eq!(nothing.facts(vec![]).work, None);
    }

    /// The header's age is the newest read among the current item's Status and own PRs' state and checks;
    /// intents don't count. The live read covers the current item, its children, its own PRs, and each child's latest.
    #[test]
    fn the_age_is_the_last_read_and_the_live_read_covers_the_children() {
        let kept_view = TrackerItemView {
            status: Some(intended(
                TrackerItemStatus::Lifecycle {
                    lifecycle: Lifecycle::InProgress,
                },
                900,
            )),
            ..view(514, None)
        };
        let mut own = pull(563, PullState::Open);
        own.state = Some(Kept {
            value: PullState::Open,
            source: Source::Read,
            at: 400,
        });
        own.checks = Some(intended(Some(Checks::Pending), 950));
        let record = WorkRecord {
            status: None,
            unpublished: None,
            blocked_by: Vec::new(),
            plan: None,
            pull_requests: vec![own],
            children: vec![
                child(view(1, None), Some(pull(570, PullState::Merged))),
                child(view(2, None), None),
            ],
        };
        assert_eq!(checked_at(Some(&kept_view), Some(&record)), Some(400));
        assert_eq!(checked_at(Some(&kept_view), None), None, "only an intent");
        assert_eq!(checked_at(Some(&view(514, Some(Lifecycle::Done))), None), Some(1));

        let scoped = Local {
            kept: Some(kept_view),
            work: Some(record),
            ..local(Some(item(514)), vec![])
        };
        assert_eq!(
            scoped.live_scope(),
            (vec![id(514), id(1), id(2)], vec![pr(563), pr(570)])
        );
        assert_eq!(scoped.known_item(&id(2)).map(|i| i.title), Some("Item 2".into()));
        assert_eq!(scoped.known_item(&id(9)), None);
    }

    /// A live read covers the part PRs it found as well as the PRs it was asked about, so the next listing, which now
    /// lists them, reuses it.
    #[test]
    fn a_live_read_covers_the_parts_it_found() {
        let part = |n| crate::relations::FoundPart {
            repository: Repository::try_from("me/app".to_string()).unwrap(),
            number: n,
            url: String::new(),
            title: format!("Part {n}"),
            head: format!("514-part-{n}"),
            target: "main".into(),
            state: PullState::Merged,
            checks: None,
        };
        let live = crate::tracker::live::Live {
            parts: vec![(id(514), vec![part(563), part(580)])],
            ..Default::default()
        };
        let pulls = covered_pulls(&[pr(563)], &live);
        assert_eq!(pulls, [pr(563), pr(580)]);
        let reads = SessionReads {
            live: Some((
                Instant::now(),
                LastRead {
                    pull_requests_read: pulls,
                    ..answered()
                },
            )),
            ..SessionReads::default()
        };
        assert!(reads.reusable(&[id(514)], &[pr(563), pr(580)], None).is_some());
    }

    /// The last watcher leaving stops the session's reads: a pending reset timer is stale when it fires, the live cache
    /// is gone, and a new watcher schedules a read again.
    #[test]
    fn unwatching_stops_the_reset_timer_and_the_reads() {
        let watched = |watched| ContextWanted {
            watched,
            provider: Some("claude-code".into()),
        };
        let mut reads = SessionReads::default();
        assert!(reads.wanted(watched(true)), "the first ask schedules a read");
        assert!(!reads.wanted(watched(true)), "one at a time");
        reads.scheduled = false;
        reads.live = Some((Instant::now(), answered()));
        reads.reset_timer += 1;
        let generation = reads.reset_timer;
        assert!(reads.timer_current(generation));
        assert!(!reads.wanted(watched(false)), "nobody watches: no read");
        assert!(!reads.timer_current(generation), "the pending timer is stale");
        assert_eq!(reads.live, None, "the next watcher gets fresh live facts");
        assert!(reads.wanted(watched(true)));
    }

    /// A held read sets one recheck, for its hold's end; a later hold takes it over, an earlier or equal one doesn't. When
    /// it's due it reads once, and only while the session is watched and no read is already scheduled.
    #[test]
    fn a_held_read_reads_again_when_the_hold_ends() {
        let mut reads = SessionReads {
            watched: true,
            ..SessionReads::default()
        };
        assert!(reads.hold(60_000), "the first hold sets a recheck");
        assert!(!reads.hold(50_000), "an earlier one is covered");
        assert!(!reads.hold(60_000), "the same one too");
        assert!(reads.hold(70_000), "a later one takes over");
        assert!(!reads.recheck_due(60_000), "the earlier timer finds it taken over");
        assert!(reads.recheck_due(70_000), "the latest reads");
        assert!(!reads.recheck_due(70_000), "once");
        reads.scheduled = false;
        assert!(reads.hold(80_000));
        reads.watched = false;
        assert!(!reads.recheck_due(80_000), "nobody watches: no read");
    }

    /// The cached answer is reused only for the items and PRs it read: a newly listed item or PR, and a write through
    /// the tracker or forge, each read again. A read already running when the write lands mustn't keep its answer.
    #[test]
    fn the_live_answer_is_reused_only_while_it_covers_the_list_and_no_write_came() {
        let mut reads = SessionReads {
            live: Some((Instant::now(), answered())),
            ..SessionReads::default()
        };
        assert_eq!(reads.reusable(&[id(514)], &[pr(563)], None), Some(answered()));
        assert_eq!(
            reads.reusable(&[], &[], None),
            Some(answered()),
            "nothing listed: still covered"
        );
        assert_eq!(
            reads.reusable(&[id(514)], &[pr(563), pr(570)], None),
            None,
            "#570 is new: read again"
        );
        assert_eq!(
            reads.reusable(&[id(514), id(1)], &[pr(563)], None),
            None,
            "a new child: read again"
        );

        assert_eq!(reads.reusable(&[id(514)], &[pr(563)], Some(&id(514))), Some(answered()));
        assert_eq!(
            reads.reusable(&[id(514)], &[pr(563)], Some(&id(1))),
            None,
            "another item is current: what it blocks wasn't asked"
        );

        let before = reads.writes;
        reads.written();
        assert_eq!(reads.reusable(&[], &[pr(563)], None), None, "a write drops it");
        assert_ne!(
            reads.writes, before,
            "a read that began before the write sees it moved and keeps nothing"
        );

        reads.live = Some((Instant::now() - LIVE_FOR - Duration::from_secs(1), answered()));
        assert_eq!(reads.reusable(&[], &[pr(563)], None), None, "older than a minute");
    }

    /// What an item blocks stays while it can't be read; an answer with nothing clears it.
    #[test]
    fn a_failed_read_keeps_what_the_item_blocks() {
        let mut reads = SessionReads::default();
        reads.blocks(Some(&id(514)), Some(vec![item(530)]));
        assert_eq!(reads.blocking, Some((id(514), vec![item(530)])));
        reads.blocks(Some(&id(514)), None);
        assert_eq!(reads.blocking, Some((id(514), vec![item(530)])), "it failed");
        reads.blocks(None, None);
        assert_eq!(reads.blocking, Some((id(514), vec![item(530)])), "nothing was asked");
        reads.blocks(Some(&id(514)), Some(vec![]));
        assert_eq!(reads.blocking, Some((id(514), vec![])), "it blocks nothing any more");
    }

    /// Only a write through the project's tracker or forge server drops their answer and reads again, and only while an
    /// app watches; a write through another server changes nothing.
    #[test]
    fn only_the_tracker_and_forge_servers_writes_read_again() {
        let servers = vec!["linear".to_string(), "github".to_string()];
        let watched = || SessionReads {
            watched: true,
            live: Some((Instant::now(), answered())),
            ..SessionReads::default()
        };
        let mut other = watched();
        assert!(!other.write_through("browser", &servers), "another server: no read");
        assert_eq!(
            other.reusable(&[], &[pr(563)], None),
            Some(answered()),
            "its answer stays"
        );

        for server in ["linear", "github"] {
            let mut reads = watched();
            assert!(reads.write_through(server, &servers), "{server}: a read");
            assert_eq!(
                reads.reusable(&[], &[pr(563)], None),
                None,
                "{server}: the answer is dropped"
            );
        }

        let mut unwatched = SessionReads {
            live: Some((Instant::now(), answered())),
            ..SessionReads::default()
        };
        assert!(!unwatched.write_through("github", &servers), "nobody watches: nothing");
    }

    /// A working branch flows into its base; on the base (a worker back on `main` after shipping) or a detached HEAD, the
    /// row is the base; no base, no row.
    #[test]
    fn the_branch_row_is_the_working_branch_or_the_base() {
        let row =
            |branch: Option<&str>, base: Option<&str>| branch_row(branch.map(str::to_string), base.map(str::to_string));
        assert_eq!(
            row(Some("571-fix"), Some("main")),
            Some(BranchRow::Working {
                name: "571-fix".into(),
                target: "main".into()
            })
        );
        assert_eq!(
            row(Some("main"), Some("main")),
            Some(BranchRow::Base { name: "main".into() })
        );
        assert_eq!(row(None, Some("main")), Some(BranchRow::Base { name: "main".into() }));
        assert_eq!(row(Some("571-fix"), None), None);
    }

    /// The watch follows Git's HEAD, index, and refs, never Git's lock files or its objects, and never the workflow's
    /// files: the relations are recorded through the daemon, which reads again then.
    #[test]
    fn only_the_files_the_facts_come_from_count() {
        use std::path::Path;
        let records = format!("/p/{}/tasks/571", crate::project::SHARED_PATH);
        assert!(!relevant(Path::new(&format!("{records}/metadata.json"))));
        assert!(!relevant(Path::new(&format!("{records}/resource-ids.json"))));
        assert!(!relevant(Path::new(&format!("{records}/notes.md"))));
        assert!(!relevant(Path::new(&format!(
            "{records}/reviews/final-001/agent.jsonl"
        ))));
        assert!(relevant(Path::new("/p/.git/HEAD")));
        assert!(relevant(Path::new("/p/.git/MERGE_HEAD")));
        assert!(relevant(Path::new("/p/.git/index")));
        assert!(relevant(Path::new("/p/.git/refs/heads/main")));
        assert!(relevant(Path::new("/p/.git/packed-refs")));
        assert!(
            !relevant(Path::new("/p/.git/index.lock")),
            "the daemon's own reads mustn't set it off"
        );
        assert!(!relevant(Path::new("/p/.git/refs/heads/main.lock")));
        assert!(!relevant(Path::new("/p/.git/objects/ab/cdef")));
        assert!(!relevant(Path::new("/p/.git/FETCH_HEAD")));
    }
}
