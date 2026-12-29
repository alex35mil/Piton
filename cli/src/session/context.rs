//! What's around a live session, for its widgets: its work item and pull requests, what its checkout changes,
//! how full its context window is, its account's rate limits, and where and how it runs. The daemon builds it
//! (`daemon/context.rs`) and sends it to the session's watchers as `context` lines; the apps draw it. Each widget's part is
//! absent when there's nothing to show, and the apps leave that widget out.

use serde::Serialize;

use super::{SessionStatus, limits::WindowNow};
use crate::relations::{BlockedBy, SessionWork, ShownStage};

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct SessionContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<crate::project::diff::Diff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsUse>,
    /// The session's app runs, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub app_runs: Vec<crate::app_runs::ShownAppRun>,
    pub environment: Environment,
    /// Unix ms of the newest live read that confirmed the current item's kept Status or its pull requests'
    /// state; absent while only workflow tools reported them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    /// Reads that failed, each with its role and message: what's shown stays the last good values.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
}

/// What the session works on: its current item (the latest it took up), its checkout's branch, and the items it took
/// up before. Sent with a current item or a branch row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Work {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<CurrentItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchRow>,
    /// Multiple session items, multiple PRs, or a Task's first part PR.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<WorkHistory>,
}

/// The session's current item in full, from the relations' kept state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CurrentItem {
    pub item: WorkItem,
    /// The open blockers it waits for, while it's being planned or done.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<BlockedBy>,
    /// The published plan's page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// A single ordinary PR. Parts and multiple PRs appear only in History.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequest>,
    /// An Epic's or a parent Task's children, planned and started, in plan order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<WorkChild>,
}

/// One of a parent's children.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkChild {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The tracker's Status name, as last known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub progress: ChildProgress,
    /// Its latest pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequest>,
}

/// Where a child stands, for the parent's count (`3/5 done`, canceled ones left out).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildProgress {
    Open,
    Done,
    Canceled,
}

/// The items the session took up, in order: the first is its main one, the last its current one. With how many items
/// and pull requests that is, each counted once (an item taken up again is one item), for its collapsed row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkHistory {
    pub items: Vec<HistoryItem>,
    pub tasks: usize,
    pub pull_requests: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Its pull requests, in the order they were recorded, each with its state as last known.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pull_requests: Vec<PullRequest>,
    #[serde(flatten)]
    pub state: HistoryState,
}

/// What a History row shows besides the item.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HistoryState {
    /// The session's current item, lit; Work shows it in full.
    Current,
    /// Not finished: its Status as last known.
    Open {
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    /// Done or canceled: its Status, and when it finished (its latest PR's state change, else its Status's; Unix ms).
    Finished {
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        changed_at: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkItem {
    /// `#12`, `ENG-12`; absent for a Linear Project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The tracker's Status name (live).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Where the agent's work on it stands, for a workflow entity ([`Parts::context`] fills it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<ShownStage>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// As last known; absent until the forge was read or a tool reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<PullState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Checks>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    Passing,
    Failing,
    Pending,
}

/// The checkout's branch row: a working branch flowing into its target, or the base it's on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BranchRow {
    Working { name: String, target: String },
    Base { name: String },
}

/// The context window's use and the session's totals, as pi's `get_session_stats` reports them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextUse {
    /// Tokens in the window now; absent right after a compaction, until the next response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    pub window: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// The whole session's.
    pub total_tokens: u64,
    pub cost: f64,
    pub tool_calls: u64,
    /// Where `percent` stands against `[workspace.widgets.context.zones]`; absent with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone: Option<Zone>,
}

impl ContextUse {
    /// pi's `get_session_stats` data, its zone by `zones`; `None` when it has no context window (no model).
    pub fn from_stats(data: &serde_json::Value, zones: crate::config::Zones) -> Option<Self> {
        let usage = data.get("contextUsage")?;
        let int = |v: Option<&serde_json::Value>| v.and_then(serde_json::Value::as_u64);
        let percent = usage.get("percent").and_then(serde_json::Value::as_f64);
        Some(ContextUse {
            tokens: int(usage.get("tokens")),
            window: int(usage.get("contextWindow"))?,
            percent,
            total_tokens: int(data.pointer("/tokens/total")).unwrap_or(0),
            cost: data.get("cost").and_then(serde_json::Value::as_f64).unwrap_or(0.0),
            tool_calls: int(data.get("toolCalls")).unwrap_or(0),
            zone: percent.map(|percent| Zone::of(percent, zones)),
        })
    }

    /// The same use with its zone by other thresholds (the widgets' `zones` changed).
    pub fn rezoned(self, zones: crate::config::Zones) -> Self {
        Self {
            zone: self.percent.map(|percent| Zone::of(percent, zones)),
            ..self
        }
    }
}

/// Where a bar's value stands against its thresholds (the widgets' `zones`): the apps color it by this alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    Normal,
    Warning,
    Danger,
}

impl Zone {
    /// `percent`'s zone: danger from `danger`, warning from `warning`, normal below.
    pub fn of(percent: f64, zones: crate::config::Zones) -> Self {
        if percent >= f64::from(zones.danger) {
            Zone::Danger
        } else if percent >= f64::from(zones.warning) {
            Zone::Warning
        } else {
            Zone::Normal
        }
    }
}

/// The account's rate limits for the session's current provider.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LimitsUse {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<WindowNow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly: Option<WindowNow>,
    /// When the provider sent the report (Unix ms), and the session whose turn carried it.
    pub at: u64,
    pub from_session: super::SessionKey,
    /// The account's name, when the provider has more than one with a report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Environment {
    pub runtime: RuntimeDetails,
    /// The clients attached, by kind.
    pub clients: Vec<ClientKind>,
    pub fnox: Fnox,
    /// The session's MCP servers, as pi's extension last reported them.
    pub mcp: Vec<super::mcp_servers::ShownServer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuntimeDetails {
    #[default]
    Host,
    Sandbox {
        profile: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        presets: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClientKind {
    /// An app, on its device, with the name its hello gave (`client`: the Mac app sends its computer name; iOS reports a
    /// generic "iPhone" without Apple's device-name entitlement), when it gave one.
    App {
        device: crate::config::Device,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// An attached client over pi's RPC (pi.nvim through `piton attach`, a terminal).
    Attached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Fnox {
    #[default]
    Off,
    On {
        /// The secrets this session's proxy puts into its requests.
        secrets: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub role: crate::tracker::ListedRole,
    pub during: During,
    pub message: String,
}

/// What failed: reading the role, or writing a Status to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum During {
    Read,
    Write,
}

/// The facts the daemon reads off the session task (Git, the workflow's records, the tracker and forge) and hands it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    pub work: Option<Work>,
    /// Where the work stands; none for a session with no workflow entity.
    pub session_work: Option<SessionWork>,
    pub diff: Option<crate::project::diff::Diff>,
    pub checked_at: Option<u64>,
    pub problems: Vec<Problem>,
}

/// What the session task assembles a context from: its own state (stats, watchers, runtime) and what the daemon handed it.
#[derive(Debug, Clone, Default)]
pub struct Parts {
    pub facts: Facts,
    /// The session's status, which decides whether the stage shows.
    pub status: Option<SessionStatus>,
    pub stats: Option<ContextUse>,
    pub limits: Option<LimitsUse>,
    pub app_runs: Vec<crate::app_runs::ShownAppRun>,
    pub environment: Environment,
}

impl Parts {
    pub fn context(&self) -> SessionContext {
        let mut work = self.facts.work.clone();
        if let Some(current) = work.as_mut().and_then(|work| work.current.as_mut()) {
            current.item.stage = self
                .facts
                .session_work
                .as_ref()
                .and_then(|work| work.shown(self.status));
        }
        SessionContext {
            work,
            diff: self.facts.diff.clone(),
            context: self.stats.clone(),
            limits: self.limits.clone(),
            app_runs: self.app_runs.clone(),
            environment: self.environment.clone(),
            checked_at: self.facts.checked_at,
            problems: self.facts.problems.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relations::stage::Stage;

    /// The current item shows the work's stage, by whether the agent runs; work with no stage shows none.
    #[test]
    fn the_current_item_shows_its_stage() {
        let shown = |stage: Option<Stage>, status| {
            let parts = Parts {
                facts: Facts {
                    work: Some(Work {
                        current: Some(CurrentItem {
                            item: WorkItem {
                                reference: None,
                                title: "T".into(),
                                url: None,
                                status: None,
                                stage: None,
                            },
                            blocked_by: Vec::new(),
                            plan: None,
                            pull_request: None,
                            children: Vec::new(),
                        }),
                        branch: None,
                        history: None,
                    }),
                    session_work: stage.map(|stage| SessionWork { stage, blocked: false }),
                    ..Facts::default()
                },
                status: Some(status),
                ..Parts::default()
            };
            parts.context().work.unwrap().current.unwrap().item.stage
        };
        assert_eq!(
            shown(Some(Stage::Shipped), SessionStatus::Idle),
            Some(ShownStage::Shipped)
        );
        assert_eq!(shown(Some(Stage::Shipped), SessionStatus::Working), None);
        assert_eq!(shown(None, SessionStatus::Working), None);
    }

    /// pi 1.5.2's `get_session_stats` data, as its RPC docs show it; right after a compaction its tokens are null.
    #[test]
    fn reads_pis_session_stats() {
        let data = serde_json::json!({
            "tokens": {"input": 50000, "output": 10000, "cacheRead": 40000, "cacheWrite": 5000, "total": 105000},
            "cost": 0.45, "toolCalls": 12,
            "contextUsage": {"tokens": 60000, "contextWindow": 200000, "percent": 30}
        });
        let zones = crate::config::ZonesConfig::default().context;
        assert_eq!(
            ContextUse::from_stats(&data, zones),
            Some(ContextUse {
                tokens: Some(60000),
                window: 200000,
                percent: Some(30.0),
                total_tokens: 105000,
                cost: 0.45,
                tool_calls: 12,
                zone: Some(Zone::Normal),
            })
        );
        let compacted = serde_json::json!({"contextUsage": {"tokens": null, "contextWindow": 200000, "percent": null}});
        assert_eq!(
            ContextUse::from_stats(&compacted, zones).map(|c| (c.tokens, c.percent, c.zone)),
            Some((None, None, None)),
            "no percent, no zone"
        );
        assert_eq!(
            ContextUse::from_stats(&serde_json::json!({"cost": 1}), zones),
            None,
            "no model: no window"
        );
    }

    #[test]
    fn zones_start_at_their_thresholds() {
        let zones = crate::config::Zones {
            warning: 80,
            danger: 90,
        };
        assert_eq!(Zone::of(79.9, zones), Zone::Normal);
        assert_eq!(Zone::of(80.0, zones), Zone::Warning);
        assert_eq!(Zone::of(89.9, zones), Zone::Warning);
        assert_eq!(Zone::of(90.0, zones), Zone::Danger);
        assert_eq!(Zone::of(100.0, zones), Zone::Danger);
        let data = serde_json::json!({"contextUsage": {"tokens": 850000, "contextWindow": 1000000, "percent": 85}});
        let usage = ContextUse::from_stats(&data, zones).unwrap();
        assert_eq!(usage.zone, Some(Zone::Warning));
        assert_eq!(
            usage
                .rezoned(crate::config::Zones {
                    warning: 60,
                    danger: 85
                })
                .zone,
            Some(Zone::Danger),
            "changed zones apply to the use already read"
        );
    }

    #[test]
    fn an_empty_context_serializes_only_its_environment() {
        let json = serde_json::to_value(SessionContext::default()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"environment": {"runtime": {"kind": "host"}, "clients": [], "fnox": {"state": "off"}, "mcp": []}})
        );
    }
}
