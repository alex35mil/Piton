//! A session's work items and pull requests as they are now, for its widgets: each item's tracker Status, each pull request's state and checks on the forge, and each GitHub
//! issue's part PRs (the forge's PRs that say `Part of` it). One round trip for the tracker (a missing item can take a
//! Linear read one more) and two in parallel for the forge (its PRs, and the issues' timelines), read with the role's
//! MCP credential as the lists are; a role that's off is skipped, and one that fails is a problem next to the other's
//! facts. A Status name is mapped to the workflow's lifecycle by the tracker's configuration, which the daemon keeps ([`Names`] maps them back for display).

use serde_json::{Value, json};

use super::{
    Context, ListedRole, Target, TrackerError,
    http::{Authorization, Client},
};
use crate::{
    config::tables::tracker::{StatusValues, TrackerProvider},
    relations::{FoundPart, Lifecycle, Repository, TrackerItemId, TrackerItemStatus},
    session::context::{Checks, PullState},
};

/// What the tracker says about the item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemState {
    pub url: Option<String>,
    /// None when the item has no Status there (not on the board).
    pub status: Option<TrackerItemStatus>,
    /// The tracker itself has it closed (a closed GitHub issue, a completed or canceled Linear one), whatever its Status.
    pub closed: bool,
}

/// What the forge says about one pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullStateNow {
    pub number: u64,
    pub state: PullState,
    pub checks: Option<Checks>,
}

/// Both roles' answers, each read on its own. `items` holds the items the tracker answered for (none when it wasn't
/// read), `missing` the ones it doesn't have or show; `pulls` names the forge's repository when it was read; `parts` holds each GitHub issue's part PRs the forge
/// answered for, finished ones first in the order they closed, then open ones.
#[derive(Debug, Default)]
pub struct Live {
    pub items: Vec<(TrackerItemId, ItemState)>,
    pub missing: Vec<TrackerItemId>,
    pub pulls: Option<(Repository, Vec<PullStateNow>)>,
    pub parts: Vec<(TrackerItemId, Vec<FoundPart>)>,
    pub problems: Vec<(ListedRole, String)>,
}

impl Live {
    /// The part PRs it found, by number: the read covers them too.
    pub fn found_pulls(&self) -> impl Iterator<Item = u64> + '_ {
        self.parts
            .iter()
            .flat_map(|(_, parts)| parts.iter().map(|part| part.number))
    }
}

/// The names a workspace's tracker shows for each lifecycle, to show a kept value as the tracker names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Names {
    issues: StatusValues,
    /// A Linear Project's Status names; GitHub's are the issues'.
    projects: StatusValues,
}

impl Names {
    /// A kept Status as the tracker names it, for `item`'s kind.
    pub fn status(&self, item: &TrackerItemId, status: &TrackerItemStatus) -> String {
        let values = match item {
            TrackerItemId::GitHub { .. } | TrackerItemId::LinearIssue { .. } => &self.issues,
            TrackerItemId::LinearProject { .. } => &self.projects,
        };
        match status {
            TrackerItemStatus::Lifecycle { lifecycle } => lifecycle_name(values, *lifecycle).to_string(),
            TrackerItemStatus::Unmapped { name } => name.clone(),
        }
    }
}

/// `workspace`'s tracker's names; none when it has no tracker.
pub fn names(context: &Context<'_>, workspace: &std::path::Path) -> Option<Names> {
    let workspace = crate::launch::resolve_workspace(workspace).ok()?;
    let trust = (context.trust)(&workspace).ok()?;
    let resolved = crate::config::resolve(
        &workspace,
        &context.config.paths,
        crate::config::SessionRuntime::Host,
        &trust.filter(),
    )
    .ok()?;
    match resolved.tracker.ok()? {
        crate::config::Role::On { config, .. } => Some(match config {
            TrackerProvider::GitHub(github) => Names {
                issues: github.fields.status.values.clone(),
                projects: github.fields.status.values.clone(),
            },
            TrackerProvider::Linear(linear) => Names {
                issues: linear.statuses.issues.clone(),
                projects: linear.statuses.projects.clone(),
            },
        }),
        crate::config::Role::Off(_) => None,
    }
}

pub(super) fn lifecycle_name(values: &StatusValues, lifecycle: Lifecycle) -> &str {
    match lifecycle {
        Lifecycle::Backlog => values.backlog.as_str(),
        Lifecycle::Todo => values.todo.as_str(),
        Lifecycle::InProgress => values.in_progress.as_str(),
        Lifecycle::InReview => values.in_review.as_str(),
        Lifecycle::Done => values.done.as_str(),
        Lifecycle::Canceled => values.canceled.as_str(),
    }
}

/// A Status name as the workflow's lifecycle, by the configured names; a name the configuration doesn't list is kept
/// as it is.
fn status_of(values: &StatusValues, name: String) -> TrackerItemStatus {
    let lifecycle = [
        Lifecycle::Backlog,
        Lifecycle::Todo,
        Lifecycle::InProgress,
        Lifecycle::InReview,
        Lifecycle::Done,
        Lifecycle::Canceled,
    ]
    .into_iter()
    .find(|lifecycle| lifecycle_name(values, *lifecycle) == name);
    match lifecycle {
        Some(lifecycle) => TrackerItemStatus::Lifecycle { lifecycle },
        None => TrackerItemStatus::Unmapped { name },
    }
}

/// The items `items` names (the session's current item first, then its children) and the pull requests `pulls` (numbers
/// in the forge's repository), as `workspace`'s tracker and forge say now.
pub async fn read(context: &Context<'_>, workspace: &std::path::Path, items: &[TrackerItemId], pulls: &[u64]) -> Live {
    let mut timings = super::Timings::default();
    let mut live = Live::default();
    let roles = match super::target(context, workspace, &mut timings).await {
        Ok(Target::Roles(roles)) => *roles,
        Ok(Target::WorkflowsOff(_) | Target::NoTracker(_)) => return live,
        Err(e) => {
            live.problems.push((ListedRole::Tracker, e.to_string()));
            return live;
        }
    };
    // The issues whose parts the forge is asked for: the GitHub tracker's own, in its repository.
    let issues = match &roles.tracker {
        Some(Ok(connection)) => match &connection.tracker {
            TrackerProvider::GitHub(config) => Some(Issues {
                repository: (
                    config.repository.owner.as_str().to_string(),
                    config.repository.repo.as_str().to_string(),
                ),
                items: items
                    .iter()
                    .filter(|item| holds(&connection.tracker, item))
                    .cloned()
                    .collect(),
            }),
            TrackerProvider::Linear(_) => None,
        },
        Some(Err(_)) | None => None,
    }
    .filter(|issues| !issues.items.is_empty());
    if let (Some(tracker), false) = (roles.tracker, items.is_empty()) {
        match tracker {
            Ok(connection) => match item_states(&connection.client, &connection.tracker, items).await {
                Ok(read) => (live.items, live.missing) = (read.states, read.missing),
                Err(e) => live.problems.push((ListedRole::Tracker, e.to_string())),
            },
            Err(e) => live.problems.push((ListedRole::Tracker, e.to_string())),
        }
    }
    // The forge is read when there are PRs or issues to ask about: an item with no recorded PR still has its parts read.
    if let (Some(forge), false) = (roles.forge, pulls.is_empty() && issues.is_none()) {
        match forge {
            Ok(connection) => {
                let name = format!(
                    "{}/{}",
                    connection.forge.repository.owner.as_str(),
                    connection.forge.repository.repo.as_str()
                );
                match Repository::try_from(name) {
                    Ok(repository) => {
                        let (states, parts) = futures_util::join!(
                            async {
                                match pulls.is_empty() {
                                    true => None,
                                    false => Some(pull_states(&connection.client, &connection.forge, pulls).await),
                                }
                            },
                            async {
                                match &issues {
                                    Some(issues) => Some(issue_parts(&connection.client, &repository, issues).await),
                                    None => None,
                                }
                            }
                        );
                        match states {
                            Some(Ok(states)) => live.pulls = Some((repository, states)),
                            Some(Err(e)) => live.problems.push((ListedRole::Forge, e.to_string())),
                            None => {}
                        }
                        match parts {
                            Some(Ok(parts)) => live.parts = parts,
                            Some(Err(e)) => live.problems.push((ListedRole::Forge, e.to_string())),
                            None => {}
                        }
                    }
                    Err(e) => live.problems.push((ListedRole::Forge, e)),
                }
            }
            Err(e) => live.problems.push((ListedRole::Forge, e.to_string())),
        }
    }
    live
}

/// The GitHub tracker's issues whose part PRs a read asks the forge for: its repository and its items there.
pub(super) struct Issues {
    /// `(owner, repo)`.
    pub repository: (String, String),
    pub items: Vec<TrackerItemId>,
}

/// How many of an issue's cross-references a read takes: one page.
const TIMELINE_PAGE: usize = 100;

/// Each issue's part PRs, from its timeline's cross-references, in one query read with the forge's credential (each issue
/// an alias, `i<n>`; one the forge can't see is left out and logged). A part is a PR in `forge` whose body has the line
/// the workflow renders for it: `Part of #N` in the issue's own repository, `Part of owner/repo#N` from another.
pub(super) async fn issue_parts(
    client: &Client,
    forge: &Repository,
    issues: &Issues,
) -> Result<Vec<(TrackerItemId, Vec<FoundPart>)>, TrackerError> {
    let fields: String = issues
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            TrackerItemId::GitHub { number, .. } => Some(format!(
                "i{index}: issue(number: {number}) {{ timelineItems(first: {TIMELINE_PAGE}, \
                 itemTypes: [CROSS_REFERENCED_EVENT]) {{ nodes {{ ... on CrossReferencedEvent {{ source {{ \
                 __typename ... on PullRequest {{ number url title body state isDraft headRefName baseRefName \
                 mergedAt closedAt repository {{ nameWithOwner }} \
                 commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }} }} }} }} }} }} "
            )),
            TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. } => None,
        })
        .collect();
    let query =
        format!("query($owner: String!, $repo: String!) {{ repository(owner: $owner, name: $repo) {{ {fields}}} }}");
    let (owner, repo) = &issues.repository;
    let read = client
        .data_by_alias(
            client.endpoints().github.as_str(),
            Authorization::Bearer,
            &query,
            json!({"owner": owner, "repo": repo}),
            &["repository"],
        )
        .await?;
    for (alias, message) in &read.missing {
        crate::debug!("live read: {alias}'s parts are missing: {message}");
    }
    Ok(issues
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let TrackerItemId::GitHub { number, .. } = item else {
                return None;
            };
            let issue = read
                .data
                .pointer(&format!("/repository/i{index}"))
                .filter(|node| !node.is_null())?;
            let reference = part_of_reference(owner, repo, *number, forge);
            Some((item.clone(), parts_of(issue, forge, &reference)))
        })
        .collect())
}

/// What a part's PR names after `Part of`, as the workflow's `partOfReference` writes it: `#N` in the forge's own
/// repository (compared ignoring case), `owner/repo#N` from another, with the tracker's names as configured.
fn part_of_reference(owner: &str, repo: &str, number: u64, forge: &Repository) -> String {
    let tracker = format!("{owner}/{repo}");
    match tracker.eq_ignore_ascii_case(forge.as_str()) {
        true => format!("#{number}"),
        false => format!("{tracker}#{number}"),
    }
}

/// The part PRs on an issue's timeline: PRs in `forge` whose body has a line that is `Part of <reference>` (the
/// workflow's `hasPartOfLine`), each once; finished ones first in the order they closed (then by number), then open ones.
fn parts_of(issue: &Value, forge: &Repository, reference: &str) -> Vec<FoundPart> {
    let line = format!("Part of {reference}");
    let nodes = issue
        .pointer("/timelineItems/nodes")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut parts: Vec<(Option<String>, FoundPart)> = Vec::new();
    for source in nodes.iter().filter_map(|node| node.get("source")) {
        if source.get("__typename").and_then(Value::as_str) != Some("PullRequest") {
            continue;
        }
        let in_forge = source
            .pointer("/repository/nameWithOwner")
            .and_then(Value::as_str)
            .is_some_and(|name| name.eq_ignore_ascii_case(forge.as_str()));
        let says_part = source
            .get("body")
            .and_then(Value::as_str)
            .is_some_and(|body| body.lines().any(|l| l.trim() == line));
        if !in_forge || !says_part {
            continue;
        }
        let Some(pull) = pull_of(source) else { continue };
        let field = |name: &str| source.get(name).and_then(Value::as_str).map(str::to_string);
        let (Some(url), Some(title), Some(head), Some(target)) =
            (field("url"), field("title"), field("headRefName"), field("baseRefName"))
        else {
            continue;
        };
        // A PR that references the issue twice shows up twice.
        if parts.iter().any(|(_, part)| part.number == pull.number) {
            continue;
        }
        let closed = field("mergedAt").or_else(|| field("closedAt"));
        parts.push((
            closed,
            FoundPart {
                repository: forge.clone(),
                number: pull.number,
                url,
                title,
                head,
                target,
                state: pull.state,
                checks: pull.checks,
            },
        ));
    }
    // Finished ones first, by when they closed; then the open ones.
    parts.sort_by(|(a_closed, a), (b_closed, b)| {
        let finished = |part: &FoundPart| match part.state {
            PullState::Merged | PullState::Closed => 0,
            PullState::Open | PullState::Draft => 1,
        };
        finished(a)
            .cmp(&finished(b))
            .then_with(|| a_closed.cmp(b_closed))
            .then_with(|| a.number.cmp(&b.number))
    });
    parts.into_iter().map(|(_, part)| part).collect()
}

/// What the tracker answered about the items asked for.
#[derive(Debug, Default)]
pub(super) struct ItemsRead {
    pub states: Vec<(TrackerItemId, ItemState)>,
    pub missing: Vec<TrackerItemId>,
}

/// The items' Status from the tracker, in one query (each item an alias, `i<n>`). Items this tracker can't
/// hold (another repository's issue, another provider's) are skipped. One the tracker answers as missing (deleted,
/// transferred, not visible) is named apart and logged.
pub(super) async fn item_states(
    client: &Client,
    tracker: &TrackerProvider,
    items: &[TrackerItemId],
) -> Result<ItemsRead, TrackerError> {
    let mut found = ItemsRead::default();
    let mut asked: Vec<(usize, &TrackerItemId)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| holds(tracker, item))
        .collect();
    // A missing item can null a Linear answer whole (its fields aren't nullable): ask again without it.
    for _ in 0..=items.len() {
        if asked.is_empty() {
            return Ok(found);
        }
        let read = aliased_read(client, tracker, &asked).await?;
        for (alias, message) in &read.missing {
            let index = alias.strip_prefix('i').and_then(|n| n.parse::<usize>().ok());
            if let Some(item) = index.and_then(|index| items.get(index)) {
                crate::debug!("live read: {item} is missing: {message}");
                found.missing.push(item.clone());
            }
            asked.retain(|(i, _)| format!("i{i}") != *alias);
        }
        if read.data.is_null() {
            continue;
        }
        found.states = asked
            .iter()
            .filter_map(|(index, item)| {
                let node = aliased(tracker, &read.data, *index)?;
                Some(((*item).clone(), item_state(tracker, item, node)))
            })
            .collect();
        return Ok(found);
    }
    Ok(found)
}

/// Whether `item` is one `tracker` can read: an issue in its repository, or a Linear issue or Project.
pub(super) fn holds(tracker: &TrackerProvider, item: &TrackerItemId) -> bool {
    match (tracker, item) {
        (TrackerProvider::GitHub(config), TrackerItemId::GitHub { owner, repo, .. }) => {
            format!("{owner}/{repo}").eq_ignore_ascii_case(&super::github::repository(config))
        }
        (TrackerProvider::Linear(_), TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. }) => true,
        (TrackerProvider::GitHub(_), TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. })
        | (TrackerProvider::Linear(_), TrackerItemId::GitHub { .. }) => false,
    }
}

/// The alias `i<index>`'s node in a by-alias answer; none when it's null.
fn aliased<'a>(tracker: &TrackerProvider, data: &'a Value, index: usize) -> Option<&'a Value> {
    let pointer = match tracker {
        TrackerProvider::GitHub(_) => format!("/repository/i{index}"),
        TrackerProvider::Linear(_) => format!("/i{index}"),
    };
    data.pointer(&pointer).filter(|node| !node.is_null())
}

/// One query for `asked` (each `(index, item)` as alias `i<index>`), read by alias.
async fn aliased_read(
    client: &Client,
    tracker: &TrackerProvider,
    asked: &[(usize, &TrackerItemId)],
) -> Result<super::http::AliasedData, TrackerError> {
    match tracker {
        TrackerProvider::GitHub(config) => {
            let fields: String = asked
                .iter()
                .filter_map(|(index, item)| match item {
                    TrackerItemId::GitHub { number, .. } => Some(format!(
                        "i{index}: issue(number: {number}) {{ url state projectItems(first: 20) {{ nodes {{ \
                         project {{ number owner {{ ... on User {{ login }} ... on Organization {{ login }} }} }} \
                         status: fieldValueByName(name: $status) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} \
                         }} }} }} "
                    )),
                    TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. } => None,
                })
                .collect();
            let query = format!(
                "query($owner: String!, $repo: String!, $status: String!) {{ \
                 repository(owner: $owner, name: $repo) {{ {fields}}} }}"
            );
            Ok(client
                .data_by_alias(
                    client.endpoints().github.as_str(),
                    Authorization::Bearer,
                    &query,
                    json!({
                        "owner": config.repository.owner.as_str(),
                        "repo": config.repository.repo.as_str(),
                        "status": config.fields.status.field.as_str(),
                    }),
                    &["repository"],
                )
                .await?)
        }
        TrackerProvider::Linear(_) => {
            let mut variables = serde_json::Map::new();
            let mut params = Vec::new();
            let mut fields = String::new();
            for (index, item) in asked {
                let (id, field) = match item {
                    TrackerItemId::LinearIssue { id } => (id, "issue(id: $v) { url state { name type } }"),
                    TrackerItemId::LinearProject { id } => (id, "project(id: $v) { url status { name type } }"),
                    TrackerItemId::GitHub { .. } => continue,
                };
                params.push(format!("$v{index}: String!"));
                variables.insert(format!("v{index}"), Value::String(id.clone()));
                fields.push_str(&format!("i{index}: {} ", field.replace("$v", &format!("$v{index}"))));
            }
            let query = format!("query({}) {{ {fields}}}", params.join(", "));
            Ok(client
                .data_by_alias(
                    client.endpoints().linear.as_str(),
                    Authorization::Key,
                    &query,
                    Value::Object(variables),
                    &[],
                )
                .await?)
        }
    }
}

/// An item's state from its node in the answer.
fn item_state(tracker: &TrackerProvider, item: &TrackerItemId, node: &Value) -> ItemState {
    match tracker {
        TrackerProvider::GitHub(config) => github_item(node, config),
        TrackerProvider::Linear(linear) => {
            let values = match item {
                TrackerItemId::LinearProject { .. } => &linear.statuses.projects,
                TrackerItemId::LinearIssue { .. } | TrackerItemId::GitHub { .. } => &linear.statuses.issues,
            };
            ItemState {
                url: node.get("url").and_then(Value::as_str).map(str::to_string),
                status: node
                    .pointer("/state/name")
                    .or_else(|| node.pointer("/status/name"))
                    .and_then(Value::as_str)
                    .map(|name| status_of(values, name.to_string())),
                closed: node
                    .pointer("/state/type")
                    .or_else(|| node.pointer("/status/type"))
                    .and_then(Value::as_str)
                    .is_some_and(|kind| matches!(kind, "completed" | "canceled")),
            }
        }
    }
}

/// The issue's URL and its item on the configured Project board: its Status there.
fn github_item(issue: &Value, config: &crate::config::tables::tracker::GitHubTracker) -> ItemState {
    let item = issue
        .pointer("/projectItems/nodes")
        .and_then(Value::as_array)
        .and_then(|nodes| nodes.iter().find(|node| on_project(node, config)));
    ItemState {
        url: issue.get("url").and_then(Value::as_str).map(str::to_string),
        status: item
            .and_then(|item| item.pointer("/status/name"))
            .and_then(Value::as_str)
            .map(|name| status_of(&config.fields.status.values, name.to_string())),
        closed: issue.get("state").and_then(Value::as_str) == Some("CLOSED"),
    }
}

/// Whether an issue's Project item is on the configured board.
pub(super) fn on_project(item: &Value, config: &crate::config::tables::tracker::GitHubTracker) -> bool {
    item.pointer("/project/number").and_then(Value::as_u64) == Some(config.project.number.get())
        && item
            .pointer("/project/owner/login")
            .and_then(Value::as_str)
            .is_some_and(|login| login.eq_ignore_ascii_case(config.project.owner.as_str()))
}

/// Each pull request's state and its head commit's checks, in one query.
async fn pull_states(
    client: &Client,
    forge: &crate::config::tables::forge::GitHubForge,
    pulls: &[u64],
) -> Result<Vec<PullStateNow>, TrackerError> {
    let fields: Vec<String> = pulls
        .iter()
        .map(|n| {
            format!(
                "p{n}: pullRequest(number: {n}) {{ number state isDraft \
                 commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }}"
            )
        })
        .collect();
    let query = format!(
        "query($owner: String!, $repo: String!) {{ repository(owner: $owner, name: $repo) {{ {} }} }}",
        fields.join(" ")
    );
    let data = client
        .data(
            client.endpoints().github.as_str(),
            Authorization::Bearer,
            &query,
            json!({"owner": forge.repository.owner.as_str(), "repo": forge.repository.repo.as_str()}),
        )
        .await?;
    Ok(parse_pulls(&data))
}

fn parse_pulls(data: &Value) -> Vec<PullStateNow> {
    let Some(repository) = data.get("repository").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut pulls: Vec<PullStateNow> = repository.values().filter_map(pull_of).collect();
    pulls.sort_by_key(|p| p.number);
    pulls
}

/// A pull request's number, state, and its head commit's checks, from its node.
fn pull_of(pull: &Value) -> Option<PullStateNow> {
    let number = pull.get("number")?.as_u64()?;
    let state = match (
        pull.get("state")?.as_str()?,
        pull.get("isDraft").and_then(Value::as_bool),
    ) {
        ("MERGED", _) => PullState::Merged,
        ("CLOSED", _) => PullState::Closed,
        (_, Some(true)) => PullState::Draft,
        _ => PullState::Open,
    };
    let checks = pull
        .pointer("/commits/nodes/0/commit/statusCheckRollup/state")
        .and_then(Value::as_str)
        .and_then(|state| match state {
            "SUCCESS" => Some(Checks::Passing),
            "FAILURE" | "ERROR" => Some(Checks::Failing),
            "PENDING" | "EXPECTED" => Some(Checks::Pending),
            _ => None,
        });
    Some(PullStateNow { number, state, checks })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn statuses() -> StatusValues {
        serde_json::from_value(json!({
            "backlog": "Backlog", "todo": "Todo", "in_progress": "In Progress",
            "in_review": "In Review", "done": "Done", "canceled": "Canceled"
        }))
        .unwrap()
    }

    /// A GitHub tracker's names.
    pub(crate) fn names() -> Names {
        Names {
            issues: statuses(),
            projects: statuses(),
        }
    }

    /// Status names map to the lifecycle by the configured names, both ways; a name the configuration doesn't list is
    /// kept as found.
    #[test]
    fn status_names_map_by_the_configuration() {
        let values = statuses();
        let progress = status_of(&values, "In Progress".into());
        assert_eq!(
            progress,
            TrackerItemStatus::Lifecycle {
                lifecycle: Lifecycle::InProgress
            }
        );
        let blocked = status_of(&values, "Blocked".into());
        assert_eq!(blocked, TrackerItemStatus::Unmapped { name: "Blocked".into() });
        let item: TrackerItemId = "github:o/r#1".parse().unwrap();
        assert_eq!(names().status(&item, &progress), "In Progress");
        assert_eq!(names().status(&item, &blocked), "Blocked");
    }

    /// A GitHub item's Status comes from its item on the configured board; an issue that isn't on the board has none.
    #[test]
    fn a_github_items_board_values_are_read() {
        let config: crate::config::tables::tracker::GitHubTracker = serde_json::from_value(json!({
            "provider": "github", "mcp_server": "github",
            "repository": {"owner": "o", "repo": "r"},
            "project": {"owner": "o", "owner_type": "user", "number": 2},
            "fields": {
                "status": {"field": "Status", "values": {
                    "backlog": "Backlog", "todo": "Todo", "in_progress": "In Progress",
                    "in_review": "In Review", "done": "Done", "canceled": "Canceled"}},
                "priority": {"scope": "project", "field": "Priority", "values": ["High"]}
            }
        }))
        .unwrap();
        let on_board = json!({"url": "https://u", "projectItems": {"nodes": [
            {"project": {"number": 2, "owner": {"login": "O"}},
             "status": {"name": "In Review"}}
        ]}});
        assert_eq!(
            github_item(&on_board, &config),
            ItemState {
                url: Some("https://u".into()),
                status: Some(TrackerItemStatus::Lifecycle {
                    lifecycle: Lifecycle::InReview
                }),
                closed: false,
            }
        );
        let off_board = json!({"url": "https://u", "state": "CLOSED", "projectItems": {"nodes": []}});
        let off_board = github_item(&off_board, &config);
        assert_eq!((off_board.status, off_board.closed), (None, true));
    }

    #[test]
    fn reads_pull_states_and_checks() {
        let data = json!({"repository": {
            "p45": {"number": 45, "state": "OPEN", "isDraft": false,
                    "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]}},
            "p40": {"number": 40, "state": "MERGED", "isDraft": false,
                    "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]}},
            "p46": {"number": 46, "state": "OPEN", "isDraft": true, "commits": {"nodes": []}},
            "p47": null
        }});
        assert_eq!(
            parse_pulls(&data),
            [
                PullStateNow {
                    number: 40,
                    state: PullState::Merged,
                    checks: None
                },
                PullStateNow {
                    number: 45,
                    state: PullState::Open,
                    checks: Some(Checks::Failing)
                },
                PullStateNow {
                    number: 46,
                    state: PullState::Draft,
                    checks: None
                },
            ]
        );
    }
}
