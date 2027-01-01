//! Writes a work item's Status to its tracker: the only thing the daemon writes there. The name comes from the tracker's
//! configuration, and the credential is the one the reads use. `daemon/status_publishing.rs` decides what and when.

use serde_json::{Value, json};

use super::{
    Context, Target, TrackerError,
    http::{Authorization, Client},
    live,
};
use crate::{
    config::tables::tracker::{GitHubTracker, StatusValues, TrackerProvider},
    relations::{Lifecycle, TrackerItemId},
};

/// What became of a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    Written,
    /// The project has no tracker, or another one than the item's: there's nothing to write.
    NoTracker,
}

/// Sets `item`'s Status to `lifecycle`'s configured name on `workspace`'s tracker.
pub async fn publish(
    context: &Context<'_>,
    workspace: &crate::project::place::CheckoutPlace,
    item: &TrackerItemId,
    lifecycle: Lifecycle,
) -> Result<Published, TrackerError> {
    let mut tries = super::Tries::new(context, workspace);
    loop {
        let roles = match tries.target(&mut super::Timings::default()).await? {
            Target::Roles(roles) => *roles,
            Target::WorkflowsOff(_) | Target::NoTracker(_) => return Ok(Published::NoTracker),
        };
        let Some(connection) = roles.tracker else {
            return Ok(Published::NoTracker);
        };
        let connection = connection?;
        let written = write(&connection.client, &connection.tracker, item, lifecycle).await;
        if tries.answered().await {
            return written;
        }
    }
}

pub(super) async fn write(
    client: &Client,
    tracker: &TrackerProvider,
    item: &TrackerItemId,
    lifecycle: Lifecycle,
) -> Result<Published, TrackerError> {
    if !live::holds(tracker, item) {
        return Ok(Published::NoTracker);
    }
    match (tracker, item) {
        (TrackerProvider::GitHub(config), TrackerItemId::GitHub { number, .. }) => {
            github(client, config, *number, lifecycle).await?
        }
        (TrackerProvider::Linear(config), TrackerItemId::LinearIssue { id }) => {
            linear_issue(client, id, name(&config.statuses.issues, lifecycle)).await?
        }
        (TrackerProvider::Linear(config), TrackerItemId::LinearProject { id }) => {
            linear_project(client, id, name(&config.statuses.projects, lifecycle)).await?
        }
        (TrackerProvider::GitHub(_), TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. })
        | (TrackerProvider::Linear(_), TrackerItemId::GitHub { .. }) => return Ok(Published::NoTracker),
    }
    Ok(Published::Written)
}

fn name(values: &StatusValues, lifecycle: Lifecycle) -> &str {
    live::lifecycle_name(values, lifecycle)
}

/// The issue's item on the configured Project, its Status field set to the option.
async fn github(
    client: &Client,
    config: &GitHubTracker,
    number: u64,
    lifecycle: Lifecycle,
) -> Result<(), TrackerError> {
    let data = client
        .data(
            Authorization::Bearer,
            "query($owner: String!, $repo: String!, $number: Int!, $field: String!) { \
             repository(owner: $owner, name: $repo) { issue(number: $number) { projectItems(first: 20) { nodes { id \
             project { id number owner { ... on User { login } ... on Organization { login } } \
             field(name: $field) { ... on ProjectV2SingleSelectField { id options { id name } } } } } } } } }",
            json!({
                "owner": config.repository.owner.as_str(),
                "repo": config.repository.repo.as_str(),
                "number": number,
                "field": config.fields.status.field.as_str(),
            }),
        )
        .await?;
    let on_board = data
        .pointer("/repository/issue/projectItems/nodes")
        .and_then(Value::as_array)
        .and_then(|nodes| nodes.iter().find(|node| live::on_project(node, config)));
    let Some(node) = on_board else {
        return Err(TrackerError::NotFound(format!(
            "#{number} isn't on the Project board ({} {})",
            config.project.owner.as_str(),
            config.project.number
        )));
    };
    let field = config.fields.status.field.as_str();
    let wanted = name(&config.fields.status.values, lifecycle);
    let option = option_id(node.pointer("/project/field/options"), wanted)
        .ok_or_else(|| TrackerError::NotFound(format!("the Project's {field:?} field has no option {wanted:?}")))?;
    let id = |pointer: &str| node.pointer(pointer).and_then(Value::as_str).unwrap_or_default();
    client
        .data(
            Authorization::Bearer,
            "mutation($project: ID!, $item: ID!, $field: ID!, $option: String!) { \
             updateProjectV2ItemFieldValue(input: { projectId: $project, itemId: $item, fieldId: $field, \
             value: { singleSelectOptionId: $option } }) { projectV2Item { id } } }",
            json!({
                "project": id("/project/id"),
                "item": id("/id"),
                "field": id("/project/field/id"),
                "option": option,
            }),
        )
        .await?;
    Ok(())
}

async fn linear_issue(client: &Client, id: &str, wanted: &str) -> Result<(), TrackerError> {
    let data = linear(
        client,
        "query($id: String!) { issue(id: $id) { team { states(first: 100) { nodes { id name } } } } }",
        json!({"id": id}),
    )
    .await?;
    let state = option_id(data.pointer("/issue/team/states/nodes"), wanted)
        .ok_or_else(|| TrackerError::NotFound(format!("the issue's team has no status {wanted:?}")))?;
    let data = linear(
        client,
        "mutation($id: String!, $state: String!) { issueUpdate(id: $id, input: { stateId: $state }) { success } }",
        json!({"id": id, "state": state}),
    )
    .await?;
    succeeded(&data, "/issueUpdate/success")
}

async fn linear_project(client: &Client, id: &str, wanted: &str) -> Result<(), TrackerError> {
    let data = linear(
        client,
        "query { projectStatuses(first: 100) { nodes { id name } } }",
        json!({}),
    )
    .await?;
    let status = option_id(data.pointer("/projectStatuses/nodes"), wanted)
        .ok_or_else(|| TrackerError::NotFound(format!("the workspace has no Project status {wanted:?}")))?;
    let data = linear(
        client,
        "mutation($id: String!, $status: String!) { projectUpdate(id: $id, input: { statusId: $status }) { success } }",
        json!({"id": id, "status": status}),
    )
    .await?;
    succeeded(&data, "/projectUpdate/success")
}

async fn linear(client: &Client, query: &str, variables: Value) -> Result<Value, TrackerError> {
    Ok(client.data(Authorization::KeyOrBearer, query, variables).await?)
}

fn succeeded(data: &Value, pointer: &str) -> Result<(), TrackerError> {
    match data.pointer(pointer).and_then(Value::as_bool) {
        Some(true) => Ok(()),
        Some(false) | None => Err(TrackerError::NotFound("the tracker didn't take the Status".into())),
    }
}

/// The ID of the one of `options` (each `{id, name}`) that's called `wanted`.
fn option_id(options: Option<&Value>, wanted: &str) -> Option<String> {
    options?
        .as_array()?
        .iter()
        .find(|option| option.get("name").and_then(Value::as_str) == Some(wanted))?
        .get("id")?
        .as_str()
        .map(str::to_string)
}
