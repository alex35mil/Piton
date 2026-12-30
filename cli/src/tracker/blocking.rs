//! The open items an item blocks, as the tracker has them: GitHub's issue dependencies, Linear's `blocks` relations and
//! Project dependencies, oriented as the workflow tools do (`pi/workflows/extensions/integrations/blockers/`).

use serde_json::{Value, json};

use super::{
    TrackerError,
    http::{Authorization, Client},
    live::{github_item, holds, item_state},
};
use crate::{
    config::tables::tracker::TrackerProvider,
    relations::{TrackerItem, TrackerItemId, blocker::finished},
};

/// The most a read takes.
const LIMIT: usize = 50;
/// A relation of any type counts for Linear's page, so it's a larger one.
const RELATIONS: usize = 100;

/// The open items `item` blocks; none for an item this tracker doesn't hold.
pub(super) async fn blocking(
    client: &Client,
    tracker: &TrackerProvider,
    item: &TrackerItemId,
) -> Result<Vec<TrackerItem>, TrackerError> {
    // The query names only the number, which another repository's issue may share.
    if !holds(tracker, item) {
        return Ok(Vec::new());
    }
    let mut found = match (tracker, item) {
        (TrackerProvider::GitHub(config), TrackerItemId::GitHub { number, .. }) => {
            let query = format!(
                "query($owner: String!, $repo: String!, $number: Int!, $status: String!) {{ \
                 repository(owner: $owner, name: $repo) {{ issue(number: $number) {{ blocking(first: {LIMIT}) {{ nodes {{ \
                 number title url state repository {{ name owner {{ login }} }} projectItems(first: 20) {{ nodes {{ \
                 project {{ number owner {{ ... on User {{ login }} ... on Organization {{ login }} }} }} \
                 status: fieldValueByName(name: $status) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} \
                 }} }} }} }} }} }} }}"
            );
            let (owner, repo) = (config.repository.owner.as_str(), config.repository.repo.as_str());
            let data = client
                .data(
                    client.endpoints().github.as_str(),
                    Authorization::Bearer,
                    &query,
                    json!({"owner": owner, "repo": repo, "number": number, "status": config.fields.status.field.as_str()}),
                )
                .await?;
            nodes(&data, "/repository/issue/blocking/nodes")
                .iter()
                .filter(|node| {
                    let state = github_item(node, config);
                    !state.status.as_ref().and_then(finished).unwrap_or(state.closed)
                })
                .filter_map(|node| github_issue(node, owner, repo))
                .collect()
        }
        (TrackerProvider::Linear(_), TrackerItemId::LinearIssue { id }) => {
            let query = format!(
                "query($id: String!) {{ issue(id: $id) {{ relations(first: {RELATIONS}) {{ nodes {{ type relatedIssue {{ \
                 id identifier title url state {{ name type }} }} }} }} }} }}"
            );
            let data = linear(client, &query, id).await?;
            nodes(&data, "/issue/relations/nodes")
                .iter()
                .filter(|relation| text(relation, "/type") == Some("blocks"))
                .filter_map(|relation| linear_item(tracker, relation.get("relatedIssue")?, Kind::Issue))
                .collect()
        }
        (TrackerProvider::Linear(_), TrackerItemId::LinearProject { id }) => {
            const PROJECT: &str = "id name url status { name type }";
            let query = format!(
                "query($id: String!) {{ project(id: $id) {{ \
                 relations(first: {RELATIONS}) {{ nodes {{ type anchorType relatedAnchorType relatedProject {{ {PROJECT} }} }} }} \
                 inverseRelations(first: {RELATIONS}) {{ nodes {{ type anchorType relatedAnchorType project {{ {PROJECT} }} }} }} }} }}"
            );
            let data = linear(client, &query, id).await?;
            // The Project whose end comes first blocks the one whose start waits, whichever side the relation is stored on.
            let waits = |relation: &Value, anchors: (&str, &str)| {
                text(relation, "/type") == Some("dependency")
                    && (text(relation, "/anchorType"), text(relation, "/relatedAnchorType"))
                        == (Some(anchors.0), Some(anchors.1))
            };
            let own = nodes(&data, "/project/relations/nodes")
                .iter()
                .filter(|relation| waits(relation, ("end", "start")))
                .filter_map(|relation| relation.get("relatedProject"));
            let inverse = nodes(&data, "/project/inverseRelations/nodes")
                .iter()
                .filter(|relation| waits(relation, ("start", "end")))
                .filter_map(|relation| relation.get("project"));
            own.chain(inverse)
                .filter_map(|node| linear_item(tracker, node, Kind::Project))
                .collect()
        }
        // Another tracker's item: nothing to ask this one.
        (TrackerProvider::GitHub(_), TrackerItemId::LinearIssue { .. } | TrackerItemId::LinearProject { .. })
        | (TrackerProvider::Linear(_), TrackerItemId::GitHub { .. }) => Vec::new(),
    };
    found.truncate(LIMIT);
    Ok(found)
}

async fn linear(client: &Client, query: &str, id: &str) -> Result<Value, TrackerError> {
    Ok(client
        .data(
            client.endpoints().linear.as_str(),
            Authorization::Key,
            query,
            json!({ "id": id }),
        )
        .await?)
}

fn nodes<'a>(data: &'a Value, at: &str) -> &'a [Value] {
    data.pointer(at).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn text<'a>(node: &'a Value, at: &str) -> Option<&'a str> {
    node.pointer(at).and_then(Value::as_str)
}

/// An issue of `owner/repo` by its number; another repository's by its full reference.
fn github_issue(node: &Value, owner: &str, repo: &str) -> Option<TrackerItem> {
    let number = node.get("number")?.as_u64()?;
    let (its_owner, its_repo) = (text(node, "/repository/owner/login")?, text(node, "/repository/name")?);
    let own = its_owner.eq_ignore_ascii_case(owner) && its_repo.eq_ignore_ascii_case(repo);
    Some(TrackerItem {
        id: TrackerItemId::GitHub {
            owner: its_owner.to_lowercase(),
            repo: its_repo.to_lowercase(),
            number,
        },
        reference: Some(match own {
            true => format!("#{number}"),
            false => format!("{its_owner}/{its_repo}#{number}"),
        }),
        title: text(node, "/title")?.to_string(),
        url: text(node, "/url").map(str::to_string),
    })
}

#[derive(Clone, Copy)]
enum Kind {
    Issue,
    Project,
}

/// An open Linear issue or Project; none for a finished one.
fn linear_item(tracker: &TrackerProvider, node: &Value, kind: Kind) -> Option<TrackerItem> {
    let id = text(node, "/id")?.to_string();
    let (id, reference, title) = match kind {
        Kind::Issue => (
            TrackerItemId::LinearIssue { id },
            text(node, "/identifier").map(str::to_string),
            text(node, "/title")?,
        ),
        Kind::Project => (TrackerItemId::LinearProject { id }, None, text(node, "/name")?),
    };
    let state = item_state(tracker, &id, node);
    if state.status.as_ref().and_then(finished).unwrap_or(state.closed) {
        return None;
    }
    Some(TrackerItem {
        id,
        reference,
        title: title.to_string(),
        url: state.url,
    })
}
