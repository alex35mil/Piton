//! The tracker reader's decisions: which workspace states read nothing, which items count as open, how each tracker's
//! response becomes items and their kinds, the two lists' order, references, and the reply's shape. The credential's
//! value is never needed: providers are fed recorded responses (values redacted).

use serde_json::{Value, json};

use super::*;
use crate::config::tables::tracker::{GitHubTracker, LinearTracker};

pub(super) const STATUS: &str = r#"{ backlog = "Backlog", todo = "Todo", in_progress = "In Progress", in_review = "In Review", done = "Done", canceled = "Canceled" }"#;

fn github_config(epic_label: bool) -> GitHubTracker {
    let labels = match epic_label {
        true => {
            "[labels.groups.kind]\napplies_to = [\"epic\", \"deliverable\"]\ncardinality = \"exactlyOne\"\n\
             [labels.groups.kind.values.epic]\nname = \"Kind: Epic\"\ncolor = \"#8250DF\"\ndescription = \"\"\n"
        }
        false => "",
    };
    let text = format!(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = {{ owner = \"o\", repo = \"r\" }}\n\
         project = {{ owner = \"o\", owner_type = \"user\", number = 2 }}\n\
         fields.status = {{ field = \"Status\", values = {STATUS} }}\n\
         fields.priority = {{ scope = \"project\", field = \"Priority\", values = [\"Urgent\", \"High\", \"Medium\", \"Low\"] }}\n{labels}"
    );
    toml::from_str(&text).unwrap()
}

fn linear_config() -> LinearTracker {
    let text = format!(
        "provider = \"linear\"\nmcp_server = \"linear\"\nteam = \"ALE\"\n\
         statuses = {{ issues = {STATUS}, projects = {STATUS} }}\n"
    );
    toml::from_str(&text).unwrap()
}

/// A Project item as the GitHub query returns it.
fn github_node(
    number: u64,
    status: &str,
    priority: Option<&str>,
    created: &str,
    labels: &[&str],
    parent: Value,
) -> Value {
    json!({
        "status": {"name": status},
        "priority": priority.map(|p| json!({"name": p})),
        "content": {
            "__typename": "Issue",
            "number": number,
            "title": format!("Issue {number}"),
            "url": format!("https://github.com/o/r/issues/{number}"),
            "state": "OPEN",
            "createdAt": created,
            "repository": {"nameWithOwner": "o/r"},
            "labels": {"nodes": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()},
            "parent": parent,
        },
    })
}

/// A user who was never asked.
fn undecided(_: &CheckoutPlace, _: &Subject) -> Result<Standing, TrackerError> {
    Ok(Standing::Undecided)
}

/// The checkout at `path`, found.
pub(super) fn at(path: &std::path::Path) -> crate::project::place::CheckoutPlace {
    crate::project::place::CheckoutPlace::at(path).unwrap()
}

#[test]
fn github_items_kinds_and_open_filter() {
    let epic = json!({"number": 208, "title": "Sessions", "labels": {"nodes": [{"name": "Kind: Epic"}]}});
    let plain_parent = json!({"number": 9, "title": "Not an Epic", "labels": {"nodes": []}});
    let nodes = vec![
        github_node(
            208,
            "In Progress",
            Some("High"),
            "2026-11-01T00:00:00Z",
            &["Kind: Epic"],
            Value::Null,
        ),
        github_node(473, "Todo", Some("High"), "2026-11-30T00:00:00Z", &[], epic.clone()),
        github_node(10, "Backlog", None, "2026-10-01T00:00:00Z", &[], Value::Null),
        github_node(11, "Triage", Some("Unknown"), "2026-10-02T00:00:00Z", &[], plain_parent),
        // On the board with no Status: open, its Status unset.
        {
            let mut unset = github_node(17, "Todo", None, "2026-10-04T00:00:00Z", &[], Value::Null);
            unset["status"] = Value::Null;
            unset
        },
        // Closed by Status, by state, or not an issue of the repository: left out.
        github_node(12, "Done", Some("High"), "2026-10-03T00:00:00Z", &[], Value::Null),
        github_node(13, "Canceled", Some("High"), "2026-10-03T00:00:00Z", &[], Value::Null),
        {
            let mut closed = github_node(14, "Todo", None, "2026-10-03T00:00:00Z", &[], Value::Null);
            closed["content"]["state"] = json!("CLOSED");
            closed
        },
        {
            let mut other = github_node(15, "Todo", None, "2026-10-03T00:00:00Z", &[], Value::Null);
            other["content"]["repository"]["nameWithOwner"] = json!("o/other");
            other
        },
        json!({"status": {"name": "Todo"}, "content": {"__typename": "PullRequest", "number": 16}}),
        json!({"status": {"name": "Todo"}, "content": {"__typename": "DraftIssue"}}),
    ];
    let mut nodes = nodes;
    nodes[0]["databaseId"] = json!(304435234);
    let items = github::items_of(&github_config(true), &nodes);
    let refs: Vec<_> = items.iter().map(|i| i.reference.clone().unwrap()).collect();
    assert_eq!(refs, ["#208", "#473", "#10", "#11", "#17"]);
    // The board item's ID, read with it: its pane on the configured board; without one, no board page.
    assert_eq!(
        items[0].board_url.as_deref(),
        Some("https://github.com/users/o/projects/2?pane=issue&itemId=304435234")
    );
    assert_eq!(items[1].board_url, None);

    let item = |n: usize| &items[n];
    assert_eq!(item(4).status, Status::Unset);
    assert_eq!(item(0).kind, ItemKind::Epic);
    assert_eq!(
        item(1).kind,
        ItemKind::Task {
            parent: Parent::Epic {
                reference: Some("#208".into()),
                title: "Sessions".into()
            }
        }
    );
    assert_eq!(item(2).kind, ItemKind::Task { parent: Parent::None });
    // A parent without the Epic label isn't an Epic: a standalone Task.
    assert_eq!(item(3).kind, ItemKind::Task { parent: Parent::None });
    assert_eq!(item(1).id.to_string(), "github:o/r#473");
    assert_eq!(
        item(1).status,
        Status::Set {
            name: "Todo".into(),
            lifecycle: Some(OpenLifecycle::Todo)
        }
    );
    // A Status the configuration doesn't name stays listed, without a lifecycle; an unknown Priority counts as unset.
    assert_eq!(
        item(3).status,
        Status::Set {
            name: "Triage".into(),
            lifecycle: None
        }
    );
    assert_eq!(item(3).priority, None);
    assert_eq!(item(1).priority.as_deref(), Some("High"));

    // Without an Epic label, top-level work can't be told apart; a sub-issue is still a Task of its parent.
    let unlabeled = github::items_of(&github_config(false), &nodes);
    assert_eq!(unlabeled[0].kind, ItemKind::Unclassified);
    assert!(matches!(
        unlabeled[1].kind,
        ItemKind::Task {
            parent: Parent::Epic { .. }
        }
    ));
}

#[test]
fn github_filter_and_references() {
    let config = github_config(true);
    assert_eq!(
        github::filter(&config, None),
        r#"is:issue is:open repo:o/r -"Status":"Done","Canceled""#
    );
    assert_eq!(
        github::filter(&config, Some(" say \"hi\" ")),
        r#"is:issue is:open repo:o/r -"Status":"Done","Canceled" say hi"#
    );
    assert_eq!(github::reference("#473"), Some(473));
    assert_eq!(github::reference("#"), None);
    assert_eq!(github::reference("473"), None);
    assert_eq!(github::reference("#47a"), None);
}

fn linear_issue(id: &str, state: (&str, &str), priority: u64, order: f64, created: &str, project: Value) -> Value {
    let labels = ["No priority", "Urgent", "High", "Medium", "Low"];
    json!({
        "id": format!("uuid-{id}"),
        "identifier": id,
        "title": format!("Issue {id}"),
        "url": format!("https://linear.app/x/issue/{id}"),
        "priority": priority,
        "priorityLabel": labels[priority as usize],
        "prioritySortOrder": order,
        "createdAt": created,
        "state": {"name": state.0, "type": state.1},
        "project": project,
    })
}

#[test]
fn linear_items_leave_out_every_closed_state() {
    let config = linear_config();
    let project = json!({"id": "p1", "name": "Probes"});
    let issues = vec![
        linear_issue(
            "ALE-1",
            ("Todo", "unstarted"),
            2,
            -7044.0,
            "2026-09-30T00:00:00Z",
            project.clone(),
        ),
        linear_issue(
            "ALE-7",
            ("Backlog", "backlog"),
            0,
            -5979.0,
            "2026-10-23T00:00:00Z",
            Value::Null,
        ),
        linear_issue(
            "ALE-8",
            ("Triage", "triage"),
            1,
            0.0,
            "2026-10-24T00:00:00Z",
            Value::Null,
        ),
        // Linear's second canceled-type state, and closed types under any name: left out.
        linear_issue(
            "ALE-9",
            ("Duplicate", "canceled"),
            1,
            0.0,
            "2026-10-24T00:00:00Z",
            Value::Null,
        ),
        linear_issue(
            "ALE-10",
            ("Shipped", "completed"),
            1,
            0.0,
            "2026-10-24T00:00:00Z",
            Value::Null,
        ),
        // The configured Done name under an open type: still closed.
        linear_issue(
            "ALE-11",
            ("Done", "started"),
            1,
            0.0,
            "2026-10-24T00:00:00Z",
            Value::Null,
        ),
    ];
    let items = linear::issues_of(&config, &issues);
    let refs: Vec<_> = items.iter().map(|(i, _)| i.reference.clone().unwrap()).collect();
    assert_eq!(refs, ["ALE-1", "ALE-7", "ALE-8"]);
    assert_eq!(
        items[0].0.kind,
        ItemKind::Task {
            parent: Parent::Epic {
                reference: None,
                title: "Probes".into()
            }
        }
    );
    assert_eq!(items[0].0.priority.as_deref(), Some("High"));
    assert_eq!(items[0].1, Some(2));
    assert_eq!(items[1].0.priority, None);
    assert_eq!(items[1].1, None);
    assert_eq!(
        items[2].0.status,
        Status::Set {
            name: "Triage".into(),
            lifecycle: None
        }
    );

    let projects = linear::projects_of(
        &config,
        &[
            json!({"id": "p1", "name": "Probes", "url": "https://linear.app/x/project/p1", "priority": 2,
                   "priorityLabel": "High", "prioritySortOrder": 1.0, "createdAt": "2026-09-01T00:00:00Z",
                   "status": {"name": "Backlog", "type": "backlog"}}),
            json!({"id": "p2", "name": "Old", "url": "u", "priority": 2, "priorityLabel": "High",
                   "prioritySortOrder": 1.0, "createdAt": "2026-09-01T00:00:00Z",
                   "status": {"name": "Canceled", "type": "canceled"}}),
        ],
    );
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].0.kind, ItemKind::Epic);
    assert_eq!(projects[0].0.id.to_string(), "linear:project:p1");
    assert_eq!(projects[0].0.reference, None);
}

/// An item's ID is the canonical one a new session's draft keeps for it, whatever case GitHub names its repository in:
/// the app compares the draft the daemon kept with the one it sent.
#[test]
fn github_item_ids_are_canonical() {
    let mut node = github_node(726, "Todo", None, "2026-12-14T00:00:00Z", &[], Value::Null);
    node["content"]["repository"]["nameWithOwner"] = json!("O/R");
    let items = github::items_of(&github_config(true), &[node]);
    let kept: crate::relations::TrackerItem =
        serde_json::from_value(json!({"id": serde_json::to_value(&items[0].id).unwrap(), "title": "T"})).unwrap();
    assert_eq!(serde_json::to_value(&items[0].id).unwrap(), json!("github:o/r#726"));
    assert_eq!(kept.id, items[0].id);
}

#[test]
fn linear_references_and_filters() {
    assert_eq!(linear::reference("ALE-7").as_deref(), Some("ALE-7"));
    assert_eq!(linear::reference("ale-7").as_deref(), Some("ALE-7"));
    assert_eq!(linear::reference("ENG2-7").as_deref(), Some("ENG2-7"));
    assert_eq!(linear::reference("ALE-"), None);
    assert_eq!(linear::reference("ALE-7x"), None);
    assert_eq!(linear::reference("7-7"), None);

    assert_eq!(
        linear::team_filter("ALE"),
        json!({"or": [{"key": {"eq": "ALE"}}, {"name": {"eq": "ALE"}}]})
    );
    assert_eq!(
        linear::team_filter("5bdd05d9-d334-4372-a297-c813d5907e7d"),
        json!({"id": {"eq": "5bdd05d9-d334-4372-a297-c813d5907e7d"}})
    );

    // Worker items leave the server's results: issues and Projects each by their own IDs; GitHub ones don't apply.
    let active = ids(["linear:issue:i1", "linear:project:p1", "github:o/r#1"]);
    let (projects, issues) = linear::filters(&linear_config(), &active);
    assert_eq!(projects["id"], json!({"nin": ["p1"]}));
    assert_eq!(issues["id"], json!({"nin": ["i1"]}));
    assert_eq!(
        issues["state"],
        json!({"type": {"nin": ["completed", "canceled"]}, "name": {"nin": ["Done", "Canceled"]}})
    );
    let (projects, issues) = linear::filters(&linear_config(), &[]);
    assert!(projects.get("id").is_none() && issues.get("id").is_none());
}

/// Worker item IDs, parsed.
fn ids<const N: usize>(ids: [&str; N]) -> Vec<TrackerItemId> {
    ids.iter().map(|id| id.parse().unwrap()).collect()
}

fn item(reference: &str, created: &str) -> Item {
    Item {
        id: match reference.strip_prefix('#') {
            Some(number) => format!("github:o/r#{number}"),
            None => format!("linear:issue:{reference}"),
        }
        .parse()
        .unwrap(),
        reference: Some(reference.into()),
        title: reference.into(),
        url: String::new(),
        kind: ItemKind::Epic,
        status: Status::Set {
            name: "Todo".into(),
            lifecycle: Some(OpenLifecycle::Todo),
        },
        priority: None,
        created_at: created.into(),
        worker: None,
        board_url: None,
        prompt: format!("/epic {reference} {reference} "),
    }
}

#[test]
fn items_start_their_workflow() {
    let task = ItemKind::Task { parent: Parent::None };
    assert_eq!(prompt_for(&ItemKind::Epic, Some("#5"), "Plan"), "/epic #5 Plan ");
    assert_eq!(
        prompt_for(&task, Some("ENG-12"), "Fix login"),
        "/task ENG-12 Fix login "
    );
    assert_eq!(prompt_for(&ItemKind::PullRequest, Some("#9"), "Add x"), "/pr #9 Add x ");
    assert_eq!(prompt_for(&ItemKind::Unclassified, Some("#12"), "Fix"), "#12 Fix ");
    assert_eq!(prompt_for(&ItemKind::Epic, None, "Probes"), "/epic Probes ");
}

/// Linear's two server-sorted pages merge without reordering either: by Priority with Projects first within one, or
/// by creation.
#[test]
fn pages_merge_in_order() {
    let projects = || {
        vec![
            (item("p-high", "2026-01-04"), Some(2)),
            (item("p-unset", "2026-01-01"), None),
        ]
    };
    let issues = || {
        vec![
            (item("i-urgent", "2026-01-02"), Some(1)),
            (item("i-high", "2026-01-05"), Some(2)),
            (item("i-unset", "2026-01-03"), None),
        ]
    };
    let ids = |items: Vec<Item>| items.into_iter().map(|i| i.title).collect::<Vec<_>>();
    assert_eq!(
        ids(rank::by_priority(projects(), issues(), 10)),
        ["i-urgent", "p-high", "i-high", "p-unset", "i-unset"]
    );
    assert_eq!(ids(rank::by_priority(projects(), issues(), 2)), ["i-urgent", "p-high"]);
    let by_creation = |list: Vec<(Item, Option<usize>)>| {
        let mut list = list;
        list.sort_by(|a, b| b.0.created_at.cmp(&a.0.created_at));
        list
    };
    assert_eq!(
        ids(rank::recent(by_creation(projects()), by_creation(issues()), 3)),
        ["i-high", "p-high", "i-unset"]
    );
}

/// GitHub's by-Priority groups: one Project items filter per configured Priority, in order, then no Priority, aliased
/// into one query; the recent list is the issue search on the board; an issue search hit becomes a Project item with
/// this board's fields.
#[test]
fn github_requests() {
    let config = github_config(true);
    let filters = github::priority_filters(&config);
    let base = r#"is:issue is:open repo:o/r -"Status":"Done","Canceled""#;
    assert_eq!(
        filters,
        [
            format!(r#"{base} "Priority":"Urgent""#),
            format!(r#"{base} "Priority":"High""#),
            format!(r#"{base} "Priority":"Medium""#),
            format!(r#"{base} "Priority":"Low""#),
            format!(r#"{base} no:"Priority""#),
        ]
    );
    let query = github::query_for_tests(crate::config::tables::tracker::OwnerType::Org);
    assert!(query.contains("organization(login: $owner)"));
    assert!(query.contains("items(first: $first, query: $filter, orderBy: {field: POSITION, direction: ASC})"));
    assert_eq!(
        github::recent_query(&config),
        "repo:o/r is:issue is:open project:o/2 sort:created-desc"
    );

    let issue = json!({
        "number": 5, "title": "T", "url": "u", "state": "OPEN", "createdAt": "2026-01-01T00:00:00Z",
        "repository": {"nameWithOwner": "o/r"}, "labels": {"nodes": []}, "parent": null,
        "projectItems": {"nodes": [
            {"project": {"number": 7, "owner": {"login": "o"}}, "status": {"name": "Done"}, "priority": null},
            {"project": {"number": 2, "owner": {"login": "O"}}, "status": {"name": "Todo"}, "priority": {"name": "High"}},
        ]},
    });
    let items = github::items_of(&config, &[github::as_project_item(&config, &issue)]);
    assert_eq!(items.len(), 1, "this board's Status decides, not another Project's");
    assert_eq!(items[0].priority.as_deref(), Some("High"));
    // Done on this board, though open on GitHub: the issue search can't filter it, so it's dropped here.
    let mut done = issue.clone();
    done["projectItems"]["nodes"][1]["status"] = json!({"name": "Done"});
    assert!(github::items_of(&config, &[github::as_project_item(&config, &done)]).is_empty());
}

/// Writes the replies PitonKit decodes (`apps/packages/PitonKit/Tests/Fixtures/tracker.jsonl`): every reply state and
/// item kind, one per line. Fails when the committed file is stale; regenerate with `PITON_WRITE_FIXTURES=1 cargo test
/// tracker_fixture` in cli/.
#[test]
fn tracker_fixture() {
    let item =
        |reference: Option<&str>, kind: ItemKind, lifecycle: Option<OpenLifecycle>, priority: Option<&str>| Item {
            id: match reference {
                Some(linear) if !linear.starts_with('#') => format!("linear:issue:{linear}"),
                Some(github) => format!("github:o/r{github}"),
                None => "linear:project:p1".into(),
            }
            .parse()
            .unwrap(),
            prompt: prompt_for(&kind, reference, "Tracker issues for creation"),
            reference: reference.map(str::to_string),
            title: "Tracker issues for creation".into(),
            url: "https://github.com/o/r/issues/473".into(),
            kind,
            status: match lifecycle {
                Some(lifecycle) => Status::Set {
                    name: "In Progress".into(),
                    lifecycle: Some(lifecycle),
                },
                // The fixture's item without a lifecycle has no Status at all.
                None => Status::Unset,
            },
            priority: priority.map(str::to_string),
            created_at: "2026-11-30T09:50:59Z".into(),
            worker: None,
            board_url: None,
        };
    let task = ItemKind::Task {
        parent: Parent::Epic {
            reference: Some("#208".into()),
            title: "Sessions".into(),
        },
    };
    let unmapped = Item {
        status: Status::Set {
            name: "Triage".into(),
            lifecycle: None,
        },
        ..item(Some("#10"), ItemKind::Epic, None, None)
    };
    let replies = [
        serde_json::to_value(Listing::Ready {
            provider: Some(Provider::Github),
            items: vec![
                Item {
                    board_url: Some("https://github.com/users/o/projects/2?pane=issue&itemId=304435234".into()),
                    ..item(Some("#473"), task, Some(OpenLifecycle::InProgress), Some("High"))
                },
                item(Some("#208"), ItemKind::Epic, Some(OpenLifecycle::Todo), None),
                item(Some("#9"), ItemKind::Task { parent: Parent::None }, None, None),
                item(Some("#12"), ItemKind::Unclassified, Some(OpenLifecycle::Backlog), None),
                unmapped,
                item(Some("#77"), ItemKind::PullRequest, None, None),
                // Found by a reference while a worker is for it.
                Item {
                    worker: Some("/p/r.workers/12-fix-login".into()),
                    ..item(
                        Some("#12"),
                        ItemKind::Unclassified,
                        Some(OpenLifecycle::InProgress),
                        None,
                    )
                },
            ],
            problems: vec![],
        }),
        serde_json::to_value(Listing::WorkflowsOff {
            path: "/h/.config/piton/config.toml".into(),
        }),
        serde_json::to_value(Listing::NoTracker(crate::config::RoleOff::Absent)),
        serde_json::to_value(Listing::NoTracker(crate::config::RoleOff::Disabled {
            path: "/r/.piton/config.toml".into(),
        })),
        serde_json::to_value(Listing::Ready {
            provider: Some(Provider::Linear),
            items: vec![item(
                Some("ALE-7"),
                ItemKind::Task {
                    parent: Parent::Epic {
                        reference: None,
                        title: "Probes".into(),
                    },
                },
                Some(OpenLifecycle::InReview),
                Some("Urgent"),
            )],
            problems: vec![RoleProblem {
                role: ListedRole::Forge,
                message: "GITHUB_TOKEN isn't set in the environment of a session in /r".into(),
            }],
        }),
        // A forge alone: its pull requests, and no tracker provider.
        serde_json::to_value(Listing::Ready {
            provider: None,
            items: vec![item(Some("#78"), ItemKind::PullRequest, None, None)],
            problems: vec![],
        }),
    ];
    let content = replies
        .into_iter()
        .map(|v| v.unwrap().to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apps/packages/PitonKit/Tests/Fixtures/tracker.jsonl");
    if std::env::var_os("PITON_WRITE_FIXTURES").is_some() {
        std::fs::write(&path, &content).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap_or_default(),
        content,
        "stale tracker fixture: run `PITON_WRITE_FIXTURES=1 cargo test tracker_fixture` in cli/"
    );
}

#[test]
fn replies_carry_their_state() {
    let off = serde_json::to_value(Listing::WorkflowsOff {
        path: "/g/config.toml".into(),
    })
    .unwrap();
    assert_eq!(off, json!({"state": "workflows_off", "path": "/g/config.toml"}));
    let absent = serde_json::to_value(Listing::NoTracker(crate::config::RoleOff::Absent)).unwrap();
    assert_eq!(absent, json!({"state": "no_tracker", "reason": "absent"}));
    let disabled = serde_json::to_value(Listing::NoTracker(crate::config::RoleOff::Disabled {
        path: "/r/.piton/config.toml".into(),
    }))
    .unwrap();
    assert_eq!(
        disabled,
        json!({"state": "no_tracker", "reason": "disabled", "path": "/r/.piton/config.toml"})
    );
    let ready = serde_json::to_value(Listing::Ready {
        provider: Some(Provider::Github),
        items: vec![item("#1", "2026-01-01")],
        problems: vec![],
    })
    .unwrap();
    assert_eq!(
        ready,
        json!({
            "state": "ready",
            "provider": "github",
            "items": [{
                "id": "github:o/r#1", "reference": "#1", "title": "#1", "url": "",
                "kind": {"kind": "epic"},
                "status": {"state": "set", "name": "Todo", "lifecycle": "todo"},
                "created_at": "2026-01-01",
                "prompt": "/epic #1 #1 ",
            }],
        })
    );
    let task = serde_json::to_value(ItemKind::Task {
        parent: Parent::Epic {
            reference: Some("#208".into()),
            title: "S".into(),
        },
    })
    .unwrap();
    assert_eq!(
        task,
        json!({"kind": "task", "parent": {"kind": "epic", "reference": "#208", "title": "S"}})
    );
}

/// Workflows off and no tracker answer before any credential or request: a scratch repository and global tier, with
/// trust that has nothing to decide.
#[tokio::test]
async fn workspaces_without_a_tracker_read_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join(".piton")).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.paths.home = root.clone();
    config.paths.global = root.join("global");
    std::fs::create_dir_all(&config.paths.global).unwrap();
    let integrations = crate::integrations::Integrations::resolve(
        &crate::config::DaemonConfig::from_host_toml(
            "[integrations.mise]\nenabled = false\n[integrations.fnox]\nenabled = false\n[integrations.tailscale]\nenabled = false\n",
        ),
        &crate::launch::Env::new(),
    );
    let base_env = crate::launch::Env::new();
    let trust = |_: &crate::project::place::CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
    let workers = |_: &CheckoutPlace| Vec::new();
    let context = Context {
        config: &config,
        integrations: &integrations,
        base_env: &base_env,
        trust: &trust,
        workers: &workers,
        standing: &undecided,
        launch_trust: &as_read,
        project: &one_project,
        tokens: &Tokens::default(),
    };

    let (absent, timings) = list(&context, &at(&repo), List::Priority).await;
    assert_eq!(absent.unwrap(), Listing::NoTracker(crate::config::RoleOff::Absent));
    assert!(timings.config.is_some() && timings.credential.is_none() && timings.tracker.is_none());
    assert_eq!(
        role_servers(&context, &at(&repo)).unwrap(),
        Vec::<String>::new(),
        "no role, no server"
    );

    // The servers a write may change the context through: the forge's when only it is on.
    std::fs::write(
        repo.join(".piton/config.toml"),
        "[tracker]\nprovider = \"none\"\n[forge]\nprovider = \"github\"\nmcp_server = \"gh-work\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    assert_eq!(role_servers(&context, &at(&repo)).unwrap(), vec!["gh-work".to_string()]);

    std::fs::write(repo.join(".piton/config.toml"), "[tracker]\nprovider = \"none\"\n").unwrap();
    assert_eq!(
        search(&context, &at(&repo), "x").await.0.unwrap(),
        Listing::NoTracker(crate::config::RoleOff::Disabled {
            path: repo.join(".piton/config.toml")
        })
    );

    let global = config.paths.global.join("config.toml");
    std::fs::write(&global, "[workflows]\nenabled = false\n").unwrap();
    assert_eq!(
        list(&context, &at(&repo), List::Recent).await.0.unwrap(),
        Listing::WorkflowsOff { path: global }
    );

    std::fs::write(repo.join(".piton/config.toml"), "[workflows]\nenabled = \"no\"\n").unwrap();
    assert!(matches!(
        list(&context, &at(&repo), List::Priority).await.0,
        Err(TrackerError::Config(_))
    ));
}

/// A GraphQL server on localhost: each request's `Authorization` header and body are recorded, and `answer` picks the
/// status and body from them.
pub(super) async fn graphql_server(
    answer: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/graphql", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let answer = std::sync::Arc::new(answer);
    tokio::spawn({
        let seen = seen.clone();
        async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let seen = seen.clone();
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    // One request per connection: read the head, then the body by its length.
                    let (head, body) = loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                            continue;
                        };
                        let head = String::from_utf8_lossy(&buf[..end]).to_string();
                        let length = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().to_string())
                            })
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + length {
                            break (head, buf[end + 4..end + 4 + length].to_vec());
                        }
                    };
                    let authorization = head
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("authorization: ")
                                .or_else(|| l.strip_prefix("Authorization: "))
                        })
                        .unwrap_or("")
                        .to_string();
                    // A REST read has no body: the handler sees its request line (`GET /users/…`) as `{"get": path}`.
                    let body: Value = match head.lines().next().and_then(|l| l.strip_prefix("GET ")) {
                        Some(rest) => json!({"get": rest.split(' ').next().unwrap_or("")}),
                        None => serde_json::from_slice(&body).unwrap_or(Value::Null),
                    };
                    let (status, reply) = answer(&authorization, &body);
                    seen.lock().unwrap().push((authorization, body));
                    let reply = reply.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        }
    });
    (url, seen)
}

/// A client of a GitHub stand-in, or of a Linear one when `github` is unused.
fn client(github: &str, linear: &str) -> http::Client {
    let secret = credential::Secret::for_tests("lin_api_x");
    match github {
        "http://unused" => {
            let variable = "LINEAR_API_KEY".to_string();
            http::Client::stand_in(&Access::Linear { variable }, secret, |_| linear.into())
        }
        github => {
            // The test server answers every path; a REST read goes to its root.
            let root = github.trim_end_matches("/graphql");
            let access = Access::GitHub(Agreed::for_tests("github.com", "GITHUB_TOKEN"));
            http::Client::stand_in(&access, secret, |url| url.replace("https://api.github.com", root))
        }
    }
}

/// The real trackers, read-only, from a host shell: the tracker of each project in `PITON_TRACKER_WORKSPACES`
/// (`:`-separated paths), with the credential a session there would send (through fnox when it's used): both lists, a
/// search for the first listed item's reference, and a text search for its title's first word, each with its step
/// timings. Real projects only: a scratch one wouldn't have the project's credential setup. Prints counts and
/// references only. Run it only when the tracker reader's requests change; it resolves real secrets.
/// `PITON_TRACKER_WORKSPACES=<repo>:<repo> cargo test -- --ignored real_tracker --nocapture`.
#[tokio::test]
#[ignore = "host only: reads the user's trackers with their credentials"]
async fn real_tracker() {
    let config = crate::config::DaemonConfig::for_tests();
    let base_env = crate::launch::login_shell_env()
        .await
        .expect("the login shell's environment");
    let integrations = crate::integrations::Integrations::resolve(&config, &base_env);
    let trust = |_: &crate::project::place::CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
    let workers = |_: &CheckoutPlace| Vec::new();
    let context = Context {
        config: &config,
        integrations: &integrations,
        base_env: &base_env,
        trust: &trust,
        workers: &workers,
        standing: &undecided,
        launch_trust: &as_read,
        project: &one_project,
        tokens: &Tokens::default(),
    };
    let items =
        |what: &str, started: std::time::Instant, (result, timings): (Result<Listing, TrackerError>, Timings)| {
            match result.unwrap_or_else(|e| panic!("{what}: {e}")) {
                Listing::Ready { items, .. } => {
                    let shown: Vec<_> = items
                        .iter()
                        .map(|i| i.reference.clone().unwrap_or_else(|| i.title.clone()))
                        .collect();
                    eprintln!("  {what} in {}ms ({timings}): {shown:?}", started.elapsed().as_millis());
                    items
                }
                other @ (Listing::WorkflowsOff { .. } | Listing::NoTracker(_)) => panic!("{what}: {other:?}"),
            }
        };
    let workspaces = std::env::var("PITON_TRACKER_WORKSPACES").unwrap_or_default();
    for workspace in workspaces
        .split(':')
        .filter(|w| !w.is_empty())
        .map(std::path::PathBuf::from)
    {
        eprintln!("{}", workspace.display());
        let started = std::time::Instant::now();
        let priority = items(
            "priority",
            started,
            list(&context, &at(&workspace), List::Priority).await,
        );
        let started = std::time::Instant::now();
        let recent = items("recent", started, list(&context, &at(&workspace), List::Recent).await);
        let Some(first) = priority.into_iter().chain(recent).next() else {
            continue;
        };
        let word = first.title.split_whitespace().next().unwrap_or_default().to_string();
        for query in first.reference.iter().cloned().chain([word]) {
            let started = std::time::Instant::now();
            items(
                &format!("search {query:?}"),
                started,
                search(&context, &at(&workspace), &query).await,
            );
        }
    }
}

/// The Status written to GitHub is the configured option of the issue's item on the configured board, addressed by the IDs
/// just read; an issue that isn't on it, and an option that isn't there, are said.
#[tokio::test]
async fn a_status_is_written_to_the_configured_board() {
    let board = |number: u64, id: &str| {
        json!({"id": format!("item-{id}"), "project": {"id": format!("project-{id}"), "number": number, "owner": {"login": "O"},
            "field": {"id": format!("field-{id}"), "options": [{"id": "rev", "name": "In Review"}, {"id": "done", "name": "Done"}]}}})
    };
    let (url, seen) = graphql_server(move |_, body| {
        let query = body["query"].as_str().unwrap_or_default();
        let nodes = match body["variables"]["number"].as_u64() {
            Some(12) => vec![board(9, "other"), board(2, "ours")],
            _ => vec![board(9, "other")],
        };
        match query.starts_with("mutation") {
            true => (
                200,
                json!({"data": {"updateProjectV2ItemFieldValue": {"projectV2Item": {"id": "x"}}}}),
            ),
            false => (
                200,
                json!({"data": {"repository": {"issue": {"projectItems": {"nodes": nodes}}}}}),
            ),
        }
    })
    .await;
    let client = client(&url, "http://unused");
    let tracker = TrackerProvider::GitHub(Box::new(github_config(false)));
    let item = |n: u64| TrackerItemId::parse(&format!("github:o/r#{n}")).unwrap();
    use crate::relations::Lifecycle;
    let written = publish::write(&client, &tracker, &item(12), Lifecycle::InReview)
        .await
        .unwrap();
    assert_eq!(written, publish::Published::Written);
    let last = || seen.lock().unwrap().last().unwrap().1["variables"].clone();
    assert_eq!(
        last(),
        json!({"project": "project-ours", "item": "item-ours", "field": "field-ours", "option": "rev"})
    );
    let requests = seen.lock().unwrap().len();
    let missing = publish::write(&client, &tracker, &item(12), Lifecycle::Canceled).await;
    assert!(missing.unwrap_err().to_string().contains("no option \"Canceled\""));
    let off_board = publish::write(&client, &tracker, &item(13), Lifecycle::Done).await;
    assert!(
        off_board
            .unwrap_err()
            .to_string()
            .contains("#13 isn't on the Project board")
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        requests + 2,
        "only reads: nothing was written"
    );
    let elsewhere = TrackerItemId::parse("github:o/other#1").unwrap();
    let written = publish::write(&client, &tracker, &elsewhere, Lifecycle::Done)
        .await
        .unwrap();
    assert_eq!(written, publish::Published::NoTracker);
}

/// Linear's issues and Projects have their own statuses; one Linear doesn't take is an error.
#[tokio::test]
async fn a_status_is_written_to_linear_issues_and_projects() {
    let statuses = json!([{"id": "s-progress", "name": "In Progress"}, {"id": "s-done", "name": "Done"}]);
    let (url, seen) = graphql_server(move |_, body| {
        let query = body["query"].as_str().unwrap_or_default();
        let data = if query.contains("issueUpdate") {
            json!({"issueUpdate": {"success": true}})
        } else if query.contains("projectUpdate") {
            json!({"projectUpdate": {"success": false}})
        } else if query.contains("projectStatuses") {
            json!({"projectStatuses": {"nodes": statuses}})
        } else {
            json!({"issue": {"team": {"states": {"nodes": statuses}}}})
        };
        (200, json!({"data": data}))
    })
    .await;
    let client = client("http://unused", &url);
    let tracker = TrackerProvider::Linear(Box::new(linear_config()));
    use crate::relations::Lifecycle;
    let issue = TrackerItemId::parse("linear:issue:i1").unwrap();
    publish::write(&client, &tracker, &issue, Lifecycle::Done)
        .await
        .unwrap();
    let last = || seen.lock().unwrap().last().unwrap().1["variables"].clone();
    assert_eq!(last(), json!({"id": "i1", "state": "s-done"}));
    let project = TrackerItemId::parse("linear:project:p1").unwrap();
    let refused = publish::write(&client, &tracker, &project, Lifecycle::InProgress).await;
    assert!(refused.is_err(), "Linear said no");
    assert_eq!(last(), json!({"id": "p1", "status": "s-progress"}));
}

fn linear_project(id: &str, priority: u64, created: &str) -> Value {
    let labels = ["No priority", "Urgent", "High", "Medium", "Low"];
    json!({"id": id, "name": format!("Project {id}"), "url": "u", "priority": priority,
           "priorityLabel": labels[priority as usize], "createdAt": created,
           "status": {"name": "Backlog", "type": "backlog"}})
}

/// Linear: one request per list, the key form first and `Bearer` after a 401, with the server doing the filtering
/// (team by key or name, open states, worker items left out) and sorting; the two pages merged by Priority.
#[tokio::test]
async fn linear_lists_in_one_round_trip() {
    let (url, seen) = graphql_server(|authorization, body| {
        if authorization != "Bearer lin_api_x" {
            return (401, json!({"errors": [{"message": "Authentication required"}]}));
        }
        let issues = [
            linear_issue(
                "ALE-1",
                ("Todo", "unstarted"),
                1,
                0.0,
                "2026-01-01T00:00:00Z",
                Value::Null,
            ),
            linear_issue(
                "ALE-2",
                ("Todo", "unstarted"),
                0,
                0.0,
                "2026-01-02T00:00:00Z",
                Value::Null,
            ),
        ];
        let projects = [linear_project("p1", 2, "2026-01-03T00:00:00Z")];
        let _ = body;
        (
            200,
            json!({"data": {"projects": {"nodes": projects}, "issues": {"nodes": issues}}}),
        )
    })
    .await;
    let active = ids(["linear:issue:gone"]);
    let items = linear::list(
        &client("http://unused", &url),
        &linear_config(),
        List::Priority,
        &active,
    )
    .await
    .unwrap();
    let ids: Vec<_> = items
        .iter()
        .map(|i| i.reference.clone().unwrap_or_else(|| i.title.clone()))
        .collect();
    assert_eq!(ids, ["ALE-1", "Project p1", "ALE-2"]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "one request, retried once with Bearer");
    assert_eq!(seen[0].0, "lin_api_x", "the key form goes first");
    assert_eq!(seen[1].0, "Bearer lin_api_x");
    let variables = &seen[1].1["variables"];
    assert_eq!(variables["first"], json!(LIST_LIMIT));
    assert_eq!(variables["issues"]["id"], json!({"nin": ["gone"]}));
    assert_eq!(variables["issues"]["team"], linear::team_filter("ALE"));
    assert_eq!(variables["issueSort"][0]["priority"]["order"], json!("Descending"));
    assert_eq!(variables["projectSort"][0]["priority"]["noPriorityFirst"], json!(false));
}

/// GitHub: the by-Priority groups are requested in parallel, one page each, and concatenated in Priority order, worker
/// items dropped and each page asked for that many more; a missing Project is a not-found error, a refusal an HTTP error
/// with GitHub's message.
#[tokio::test]
async fn github_lists_by_priority_in_parallel_and_fail_typed() {
    let (url, seen) = graphql_server(|_, body| {
        let node = |n: u64, p: &str| github_node(n, "Todo", Some(p), "2026-01-01T00:00:00Z", &[], Value::Null);
        let filter = body["variables"]["filter"].as_str().unwrap_or("");
        let nodes = if filter.ends_with(r#""Priority":"Urgent""#) {
            json!([node(1, "Urgent")])
        } else if filter.ends_with(r#""Priority":"High""#) {
            json!([node(2, "High"), node(3, "High")])
        } else if filter.ends_with(r#""Priority":"Low""#) {
            json!([node(4, "Low")])
        } else if filter.ends_with(r#"no:"Priority""#) {
            json!([github_node(5, "Todo", None, "2026-01-01T00:00:00Z", &[], Value::Null)])
        } else {
            json!([])
        };
        (
            200,
            json!({"data": {"owner": {"projectV2": {"items": {"nodes": nodes}}}}}),
        )
    })
    .await;
    let active = ids(["github:O/R#2", "github:o/other#9"]);
    let items = github::list(
        &client(&url, "http://unused"),
        &github_config(true),
        List::Priority,
        &active,
    )
    .await
    .unwrap();
    let refs: Vec<_> = items.iter().map(|i| i.reference.clone().unwrap()).collect();
    assert_eq!(refs, ["#1", "#3", "#4", "#5"], "#2 has a worker");
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 5, "one per configured Priority, and one for none");
    assert!(
        requests
            .iter()
            .all(|(_, body)| body["variables"]["first"] == json!(LIST_LIMIT + 1)),
        "one more for this repository's worker item"
    );

    let (missing, _) = graphql_server(|_, _| (200, json!({"data": {"owner": {"projectV2": null}}}))).await;
    let error = github::list(
        &client(&missing, "http://unused"),
        &github_config(true),
        List::Priority,
        &[],
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, TrackerError::NotFound(m) if m.contains("o/2")),
        "{error}"
    );

    let (refused, _) = graphql_server(|_, _| (401, json!({"message": "Bad credentials"}))).await;
    let error = github::search(&client(&refused, "http://unused"), &github_config(true), "x", &[])
        .await
        .unwrap_err();
    assert!(
        matches!(&error, TrackerError::Http(http::HttpError::Status { status: 401, message, .. }) if message == "Bad credentials"),
        "{error}"
    );
    assert!(
        !error.to_string().contains("lin_api_x"),
        "errors never carry the credential"
    );
}

/// GitHub's recent list reads another page only while dropped items leave it short, at most three.
#[tokio::test]
async fn github_recent_reads_more_only_when_short() {
    let (url, seen) = graphql_server(|_, body| {
        let after = body["variables"]["after"].as_str().unwrap_or("");
        let issue = |n: u64, status: &str| {
            json!({"number": n, "title": "T", "url": "u", "state": "OPEN", "createdAt": "2026-01-01T00:00:00Z",
                   "repository": {"nameWithOwner": "o/r"}, "labels": {"nodes": []}, "parent": null,
                   "projectItems": {"nodes": [{"project": {"number": 2, "owner": {"login": "o"}},
                                               "status": {"name": status}, "priority": null}]}})
        };
        let (nodes, next) = match after {
            "" => ((1..=11).map(|n| issue(n, if n % 2 == 0 { "Done" } else { "Todo" })).collect::<Vec<_>>(), Some("c1")),
            _ => ((20..=30).map(|n| issue(n, "Todo")).collect(), None),
        };
        (200, json!({"data": {"search": {"nodes": nodes, "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}}}}))
    })
    .await;
    let items = github::list(&client(&url, "http://unused"), &github_config(true), List::Recent, &[])
        .await
        .unwrap();
    assert_eq!(items.len(), LIST_LIMIT);
    assert_eq!(
        seen.lock().unwrap().len(),
        2,
        "5 of the first 11 are Done on the board: one more page"
    );
}

/// The forge's incoming pull requests come from its own repository, newest first, without the viewer's own; a search
/// for a reference keeps only the one it names.
#[tokio::test]
async fn the_forge_lists_incoming_pull_requests() {
    let (url, seen) = graphql_server(|_, body| {
        let q = body.pointer("/variables/q").and_then(Value::as_str).unwrap_or("").to_string();
        let mut nodes = vec![
            json!({"number": 9, "title": "Add x", "url": "u9", "createdAt": "2026-11-30T00:00:00Z", "author": {"login": "them"}}),
            json!({"number": 8, "title": "Mine", "url": "u8", "createdAt": "2026-11-29T00:00:00Z", "author": {"login": "me"}}),
        ];
        if q.contains(" 19") {
            nodes.insert(0, json!({"number": 19, "title": "Mentions 9", "url": "u19", "createdAt": "2026-11-28T00:00:00Z", "author": {"login": "them"}}));
        }
        (200, json!({"data": {"viewer": {"login": "me"}, "search": {"nodes": nodes}}}))
    })
    .await;
    let forge: crate::config::tables::forge::GitHubForge = toml::from_str(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    let recent = forge::recent(&client(&url, "http://unused"), &forge, None)
        .await
        .unwrap();
    assert_eq!(
        recent.iter().map(|i| i.reference.clone().unwrap()).collect::<Vec<_>>(),
        ["#9"]
    );
    assert_eq!(recent[0].prompt, "/pr #9 Add x ");
    let q = seen.lock().unwrap()[0]
        .1
        .pointer("/variables/q")
        .and_then(Value::as_str)
        .unwrap()
        .to_string();
    assert!(q.starts_with("repo:o/r is:pr is:open"), "{q}");
    let named = forge::search(&client(&url, "http://unused"), &forge, None, "#19")
        .await
        .unwrap();
    assert_eq!(
        named.iter().map(|i| i.reference.clone().unwrap()).collect::<Vec<_>>(),
        ["#19"]
    );
}

/// Each role is read on its own: one that fails is a problem next to the other's items; both failing is an error.
#[tokio::test]
async fn one_role_failing_leaves_the_other() {
    let forge: crate::config::tables::forge::GitHubForge = toml::from_str(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    let connection = || Connection {
        prompt: FirstPrompt::Command,
        tracker: crate::config::tables::tracker::TrackerProvider::Linear(Box::new(linear_config())),
        client: client("http://unused", "http://unused"),
        active: vec![],
    };
    let forge_connection = || ForgeConnection {
        prompt: FirstPrompt::Command,
        repository: "o/r".to_string().try_into().unwrap(),
        forge: forge.clone(),
        board: None,
        client: client("http://unused", "http://unused"),
    };
    let failed = || TrackerError::NotFound("gone".into());
    let pr = || Item {
        kind: ItemKind::PullRequest,
        ..item("#9", "2026-11-30")
    };
    let mut timings = Timings::default();
    // The tracker fails, the forge reads: its items and the tracker's problem.
    let read = read_roles(
        Some(Ok(connection())),
        Some(Ok(forge_connection())),
        &mut timings,
        async |_: &Connection| Err(failed()),
        async |_: &ForgeConnection| Ok(vec![pr()]),
    )
    .await
    .unwrap();
    let Listing::Ready {
        provider,
        items,
        problems,
    } = read
    else {
        panic!("{read:?}")
    };
    assert_eq!(provider, Some(Provider::Linear));
    assert_eq!(items, vec![pr()]);
    assert_eq!(
        problems.iter().map(|p| p.role).collect::<Vec<_>>(),
        [ListedRole::Tracker]
    );
    // The reverse.
    let read = read_roles(
        Some(Ok(connection())),
        Some(Err(failed())),
        &mut timings,
        async |_: &Connection| Ok(vec![item("ALE-1", "2026-11-30")]),
        async |_: &ForgeConnection| Ok(vec![]),
    )
    .await
    .unwrap();
    let Listing::Ready { items, problems, .. } = read else {
        panic!("{read:?}")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(problems.iter().map(|p| p.role).collect::<Vec<_>>(), [ListedRole::Forge]);
    // Both fail: the tracker's error.
    let both = read_roles(
        Some(Ok(connection())),
        Some(Ok(forge_connection())),
        &mut timings,
        async |_: &Connection| Err(failed()),
        async |_: &ForgeConnection| Err(TrackerError::NotFound("also".into())),
    )
    .await;
    assert!(matches!(both, Err(TrackerError::NotFound(message)) if message == "gone"));
    // A forge alone: no tracker provider.
    let alone = read_roles(
        None,
        Some(Ok(forge_connection())),
        &mut timings,
        async |_: &Connection| Ok(vec![]),
        async |_: &ForgeConnection| Ok(vec![pr()]),
    )
    .await
    .unwrap();
    assert!(matches!(alone, Listing::Ready { provider: None, ref items, .. } if items.len() == 1));
}

/// A link goes to the role that reads its provider and repository or team: a GitHub issue to a GitHub tracker of that
/// repository, a pull request to the forge, a Project item pane to either; anything else to neither.
#[test]
fn links_go_to_the_role_that_reads_them() {
    let forge: crate::config::tables::forge::GitHubForge = toml::from_str(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    let github = crate::config::tables::tracker::TrackerProvider::GitHub(Box::new(github_config(false)));
    let linear = crate::config::tables::tracker::TrackerProvider::Linear(Box::new(linear_config()));
    let link = |text: &str| match query::parse(text, &[]) {
        query::Query::Link(link) => link,
        query::Query::Text(text) => panic!("{text} isn't a link"),
    };
    let issue = link("https://github.com/O/R/issues/12");
    let pull = link("https://github.com/o/r/pull/9");
    let pane = link("https://github.com/users/o/projects/2/views/1?pane=issue&issue=o%7Cr%7C12");
    let other = link("https://github.com/o/other/issues/1");
    let linear_issue = link("https://linear.app/acme/issue/ALE-7/x");
    assert!(tracker_takes(&github, &issue), "repositories compare ignoring case");
    assert!(!tracker_takes(&github, &pull) && forge_takes(&forge, &pull));
    assert!(tracker_takes(&github, &pane) && forge_takes(&forge, &pane));
    assert!(!tracker_takes(&github, &other) && !forge_takes(&forge, &other));
    assert!(tracker_takes(&linear, &linear_issue) && !tracker_takes(&github, &linear_issue));
    assert!(!tracker_takes(&linear, &issue));
    assert_eq!(other.describe(), "o/other#1");
}

/// An item found while a worker is for it names that worker; GitHub's IDs compare ignoring case.
#[test]
fn found_items_name_their_worker() {
    let listing = Listing::Ready {
        provider: Some(Provider::Github),
        items: vec![item("#12", "2026-11-30"), item("#13", "2026-11-30")],
        problems: vec![],
    };
    let workers = [crate::project::WorkerItem {
        item_id: "github:O/R#12".into(),
        worker: "/p/r.workers/12-fix".into(),
    }];
    let Listing::Ready { items, .. } = with_workers(listing, &workers) else {
        panic!("ready")
    };
    assert_eq!(
        items[0].worker.as_deref(),
        Some(std::path::Path::new("/p/r.workers/12-fix"))
    );
    assert_eq!(items[1].worker, None);
}

/// A board item's link (the board's own, by the item's ID) reads the item through GitHub's REST API and becomes a link
/// to the issue it is; one the board doesn't have, or a draft, is none.
#[tokio::test]
async fn a_board_items_link_reads_its_issue() {
    let (url, seen) = graphql_server(|_, body| match body["get"].as_str() {
        Some("/users/o/projectsV2/2/items/77") => (
            200,
            json!({"id": 77, "content_type": "Issue", "content": {"number": 12, "html_url": "https://github.com/o/r/issues/12"}}),
        ),
        Some("/users/o/projectsV2/2/items/78") => (200, json!({"id": 78, "content_type": "DraftIssue", "content": {}})),
        Some(_) | None => (404, json!({"message": "Not Found"})),
    })
    .await;
    let client = client(&url, "http://unused");
    let item = |id: u64| query::BoardItem {
        host: GitHubHost::default(),
        owner_type: crate::config::tables::tracker::OwnerType::User,
        owner: "o".into(),
        project: 2,
        item_id: id,
    };
    assert_eq!(
        github::board_item(&client, &item(77)).await.unwrap(),
        Some(query::Link::GitHub {
            host: GitHubHost::default(),
            repository: "o/r".into(),
            number: 12,
            kind: query::GitHubKind::Issue,
        })
    );
    assert_eq!(github::board_item(&client, &item(78)).await.unwrap(), None, "a draft");
    assert_eq!(
        github::board_item(&client, &item(79)).await.unwrap(),
        None,
        "not on the board"
    );
    assert!(seen.lock().unwrap()[0].0.starts_with("Bearer "));
    // Only the configured board's items are read: another owner's or number isn't.
    let board: crate::config::tables::tracker::GitHubProject =
        toml::from_str("owner = \"O\"\nowner_type = \"user\"\nnumber = 2\n").unwrap();
    let github_com = GitHubHost::default();
    assert!(item(77).on(&github_com, &board));
    assert!(!query::BoardItem { project: 3, ..item(77) }.on(&github_com, &board));
    assert!(
        !item(77).on(&GitHubHost::parse("ghe.acme.com").unwrap(), &board),
        "the same board elsewhere"
    );
}

/// A pasted Linear link to another team's issue or Project is refused, naming the team; the configured team's is
/// found; an unknown one is none. A typed reference of another team stays a quiet miss (it may be ordinary text).
#[tokio::test]
async fn linear_links_to_another_team_are_refused() {
    let (url, _) = graphql_server(|_, body| {
        let id = body.pointer("/variables/id").and_then(Value::as_str).unwrap_or("");
        let query = body["query"].as_str().unwrap_or("");
        let team = |key: &str| json!({"id": format!("t-{key}"), "key": key, "name": key});
        if query.contains("issue(id:") {
            let mut issue = linear_issue(id, ("Todo", "unstarted"), 2, 0.0, "2026-01-01T00:00:00Z", Value::Null);
            issue["team"] = match id {
                "ALE-1" => team("ALE"),
                "ENG-2" => team("ENG"),
                _ => return (200, json!({"errors": [{"message": "Entity not found"}]})),
            };
            return (200, json!({"data": {"issue": issue}}));
        }
        let mut project = linear_project(id, 2, "2026-01-01T00:00:00Z");
        project["teams"] = json!({"nodes": [team(if id == "ours" { "ALE" } else { "ENG" })]});
        (200, json!({"data": {"project": project}}))
    })
    .await;
    let client = client("http://unused", &url);
    let config = linear_config();
    assert_eq!(linear::issue(&client, &config, "ALE-1").await.unwrap().len(), 1);
    let other = linear::issue(&client, &config, "ENG-2").await.unwrap_err().to_string();
    assert!(other.contains("ENG-2 is ENG's") && other.contains("(ALE)"), "{other}");
    assert!(linear::issue(&client, &config, "ALE-9").await.unwrap().is_empty());
    assert!(
        linear::search(&client, &config, "ENG-2", &[]).await.unwrap().is_empty(),
        "typed: a quiet miss"
    );
    assert_eq!(linear::project(&client, &config, "ours").await.unwrap().len(), 1);
    let theirs = linear::project(&client, &config, "theirs")
        .await
        .unwrap_err()
        .to_string();
    assert!(theirs.contains("ENG's") && theirs.contains("(ALE)"), "{theirs}");
}

/// The widgets' live read asks for the current item and its children in one query. A child the tracker answers as
/// missing (GitHub: an error and a null alias; Linear: an error that nulls the whole answer) is left out and the others
/// are kept; the current item missing fails the read.
#[tokio::test]
async fn the_live_read_keeps_the_items_a_partial_answer_has() {
    use crate::relations::{Lifecycle, TrackerItemId, TrackerItemStatus};
    let issue = |status: &str| {
        json!({"url": "https://u", "projectItems": {"nodes": [
            {"project": {"number": 2, "owner": {"login": "o"}}, "status": {"name": status}}
        ]}})
    };
    // Issue #2 is gone; #1 is In Progress, #3 Done. Each alias answers by its number.
    let (url, seen) = graphql_server(move |_, body| {
        let query = body["query"].as_str().unwrap_or("");
        let mut repository = serde_json::Map::new();
        let mut errors = Vec::new();
        for (alias, number) in query
            .split(": issue(number: ")
            .zip(query.split(": issue(number: ").skip(1))
            .map(|(before, after)| {
                let alias = before.rsplit(' ').next().unwrap_or("").to_string();
                let number: u64 = after.split(')').next().unwrap_or("0").parse().unwrap_or(0);
                (alias, number)
            })
        {
            let value = match number {
                1 => issue("In Progress"),
                3 => issue("Done"),
                _ => {
                    errors.push(json!({"type": "NOT_FOUND", "path": ["repository", alias], "message": "Could not resolve to an Issue"}));
                    Value::Null
                }
            };
            repository.insert(alias, value);
        }
        (200, json!({"data": {"repository": repository}, "errors": errors}))
    })
    .await;
    let github = TrackerProvider::GitHub(Box::new(github_config(false)));
    let ids: Vec<TrackerItemId> = [
        "github:o/r#1",
        "github:o/r#2",
        "github:o/r#3",
        "github:other/r#4",
        "linear:issue:x",
    ]
    .iter()
    .map(|id| id.parse().unwrap())
    .collect();
    let states = live::item_states(&client(&url, "http://unused"), &github, &ids)
        .await
        .unwrap();
    let statuses: Vec<_> = states
        .states
        .iter()
        .map(|(id, s)| (id.to_string(), s.status.clone()))
        .collect();
    let lifecycle = |lifecycle| Some(TrackerItemStatus::Lifecycle { lifecycle });
    assert_eq!(
        statuses,
        [
            ("github:o/r#1".to_string(), lifecycle(Lifecycle::InProgress)),
            ("github:o/r#3".to_string(), lifecycle(Lifecycle::Done)),
        ]
    );
    {
        let seen = seen.lock().unwrap();
        let query = seen[0].1["query"].as_str().unwrap();
        assert_eq!(seen.len(), 1, "one query");
        assert!(
            query.contains("i0: issue(number: 1)") && query.contains("i2: issue(number: 3)"),
            "{query}"
        );
        assert!(
            !query.contains("i3:") && !query.contains("i4:"),
            "other repositories' and providers' items aren't asked"
        );
    }

    assert_eq!(states.missing, ids[1..2]);

    // Linear nulls the whole answer for a missing issue: asked again without it.
    let (url, seen) = graphql_server(|_, body| {
        let query = body["query"].as_str().unwrap_or("");
        match query.contains("i0:") {
            true => (
                200,
                json!({"data": null, "errors": [{"path": ["i0"], "message": "Entity not found: Issue"}]}),
            ),
            false => (
                200,
                json!({"data": {"i1": {"url": "https://l", "state": {"name": "Shipped", "type": "completed"}}}}),
            ),
        }
    })
    .await;
    let linear = TrackerProvider::Linear(Box::new(linear_config()));
    let ids: Vec<TrackerItemId> = ["linear:issue:gone", "linear:issue:a"]
        .iter()
        .map(|id| id.parse().unwrap())
        .collect();
    let states = live::item_states(&client("http://unused", &url), &linear, &ids)
        .await
        .unwrap();
    assert_eq!(
        states
            .states
            .iter()
            .map(|(id, s)| (id.to_string(), s.status.clone()))
            .collect::<Vec<_>>(),
        [(
            "linear:issue:a".to_string(),
            Some(TrackerItemStatus::Unmapped { name: "Shipped".into() })
        )]
    );
    assert!(states.states[0].1.closed, "the first one missing leaves the rest");
    assert_eq!(
        seen.lock().unwrap().len(),
        2,
        "asked, then asked again without the missing issue"
    );
}

/// What an item blocks, on each tracker: only open items, by the board's Status first; another repository's by its full
/// reference; Linear's `blocks` relations and Project dependencies in the direction that blocks.
#[tokio::test]
async fn the_open_items_an_item_blocks() {
    let issue = |number: u64, state: &str, status: Option<&str>, repo: &str| {
        let items: Vec<Value> = status
            .map(|name| json!({"project": {"number": 2, "owner": {"login": "o"}}, "status": {"name": name}}))
            .into_iter()
            .collect();
        json!({"number": number, "title": format!("Issue {number}"), "url": format!("https://g/{number}"),
               "state": state, "repository": {"name": repo, "owner": {"login": "O"}}, "projectItems": {"nodes": items}})
    };
    let nodes = json!([
        issue(2, "OPEN", Some("Todo"), "R"),
        issue(3, "OPEN", Some("Done"), "r"),
        issue(4, "CLOSED", None, "r"),
        issue(5, "OPEN", None, "lib"),
    ]);
    let (url, _) = graphql_server(move |_, _| {
        (
            200,
            json!({"data": {"repository": {"issue": {"blocking": {"nodes": nodes}}}}}),
        )
    })
    .await;
    let github = TrackerProvider::GitHub(Box::new(github_config(false)));
    let read = |found: Vec<crate::relations::TrackerItem>| -> Vec<(String, Option<String>)> {
        found.into_iter().map(|i| (i.id.to_string(), i.reference)).collect()
    };
    let named = |id: &str, reference: &str| (id.to_string(), Some(reference.to_string()));
    let one = "github:o/r#1".parse().unwrap();
    let found = blocking::blocking(&client(&url, "http://unused"), &github, &one)
        .await
        .unwrap();
    assert_eq!(
        read(found),
        [named("github:o/r#2", "#2"), named("github:o/lib#5", "O/lib#5")]
    );
    // Taken up before the project's tracker moved: the configured repository's #1 is another issue.
    let elsewhere = "github:old/r#1".parse().unwrap();
    let found = blocking::blocking(&client(&url, "http://unused"), &github, &elsewhere)
        .await
        .unwrap();
    assert_eq!(read(found), []);

    let (url, _) = graphql_server(|_, body| {
        let project = |id: &str, kind: &str| json!({"id": id, "name": id, "url": "u", "status": {"name": kind, "type": kind}});
        let edge = |from: &str, to: &str, side: &str, other: Value| {
            json!({"type": "dependency", "anchorType": from, "relatedAnchorType": to, side: other})
        };
        let issue = |id: &str, kind: &str| json!({"id": id, "identifier": id, "title": id, "url": "u", "state": {"name": kind, "type": kind}});
        let data = match body["query"].as_str().unwrap().contains("project(") {
            true => json!({"project": {
                "relations": {"nodes": [
                    edge("end", "start", "relatedProject", project("waits", "started")),
                    edge("start", "end", "relatedProject", project("blocks-it", "started")),
                    edge("end", "start", "relatedProject", project("over", "completed")),
                ]},
                "inverseRelations": {"nodes": [edge("start", "end", "project", project("waits-too", "planned"))]},
            }}),
            false => json!({"issue": {"relations": {"nodes": [
                {"type": "blocks", "relatedIssue": issue("ENG-2", "started")},
                {"type": "related", "relatedIssue": issue("ENG-3", "started")},
                {"type": "blocks", "relatedIssue": issue("ENG-4", "canceled")},
            ]}}}),
        };
        (200, json!({ "data": data }))
    })
    .await;
    let linear = TrackerProvider::Linear(Box::new(linear_config()));
    let client = client("http://unused", &url);
    let found = blocking::blocking(&client, &linear, &"linear:issue:a".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(read(found), [named("linear:issue:ENG-2", "ENG-2")]);
    let found = blocking::blocking(&client, &linear, &"linear:project:p".parse().unwrap())
        .await
        .unwrap();
    let projects = ["linear:project:waits", "linear:project:waits-too"].map(|id| (id.to_string(), None));
    assert_eq!(read(found), projects);
}

/// The widgets' live read asks the forge, in one query under the tracker's repository, for each issue's timeline: a part
/// is a PR in the forge's repository whose body has the exact `Part of` line for it (`#N` in its own repository,
/// `owner/repo#N` from another), each once, finished ones first in the order they closed, then open ones. An issue the
/// forge can't see is left out.
#[tokio::test]
async fn the_live_read_finds_an_issues_part_prs() {
    use crate::{
        relations::{Repository, TrackerItemId},
        session::context::{Checks, PullState},
    };
    let pr = |number: u64, repository: &str, body: &str, state: &str, closed: Option<&str>| {
        json!({"source": {
            "__typename": "PullRequest", "number": number, "url": format!("https://github.com/{repository}/pull/{number}"),
            "title": format!("Part {number}"), "body": body, "state": state, "isDraft": false,
            "headRefName": format!("7-part-{number}"), "baseRefName": "main",
            "mergedAt": closed, "closedAt": closed, "repository": {"nameWithOwner": repository},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}
        }})
    };
    let (url, seen) = graphql_server(move |_, _| {
        let timeline = json!({"timelineItems": {"nodes": [
            // Open, so last.
            pr(13, "o/r", "Does c.\n\nPart of #7", "OPEN", None),
            // Merged after #11, so after it.
            pr(12, "O/R", "Does b.\r\n  Part of #7  ", "MERGED", Some("2026-12-02T00:00:00Z")),
            pr(11, "o/r", "Part of #7", "CLOSED", Some("2026-12-01T00:00:00Z")),
            // The same PR twice: once.
            pr(11, "o/r", "Part of #7", "CLOSED", Some("2026-12-01T00:00:00Z")),
            // Not parts: it closes the issue, names another, sits in another repository, or is an issue.
            pr(20, "o/r", "Closes #7", "MERGED", Some("2026-12-03T00:00:00Z")),
            pr(21, "o/r", "Part of #70", "OPEN", None),
            pr(22, "o/other", "Part of #7", "OPEN", None),
            pr(23, "o/r", "See: Part of #7", "OPEN", None),
            {"source": {"__typename": "Issue"}},
        ]}});
        (
            200,
            json!({
                "data": {"repository": {"i0": timeline, "i1": null}},
                "errors": [{"path": ["repository", "i1"], "message": "Could not resolve to an Issue"}]
            }),
        )
    })
    .await;
    let forge = Repository::try_from("o/r".to_string()).unwrap();
    let issues = live::Issues {
        repository: ("o".into(), "r".into()),
        items: vec!["github:o/r#7".parse().unwrap(), "github:o/r#8".parse().unwrap()],
    };
    let parts = live::issue_parts(&client(&url, "http://unused"), &forge, &issues)
        .await
        .unwrap();
    assert_eq!(parts.len(), 1, "the issue the forge can't see is left out");
    let (item, found) = &parts[0];
    assert_eq!(*item, "github:o/r#7".parse::<TrackerItemId>().unwrap());
    assert_eq!(
        found
            .iter()
            .map(|p| (p.number, p.state, p.title.as_str(), p.head.as_str(), p.target.as_str()))
            .collect::<Vec<_>>(),
        [
            (11, PullState::Closed, "Part 11", "7-part-11", "main"),
            (12, PullState::Merged, "Part 12", "7-part-12", "main"),
            (13, PullState::Open, "Part 13", "7-part-13", "main"),
        ]
    );
    assert!(
        found
            .iter()
            .all(|p| p.checks == Some(Checks::Passing) && p.repository == forge)
    );
    let query = seen.lock().unwrap()[0].1.clone();
    assert_eq!(
        query["variables"],
        json!({"owner": "o", "repo": "r"}),
        "the tracker's repository"
    );
    let text = query["query"].as_str().unwrap();
    assert!(
        text.contains("i0: issue(number: 7)") && text.contains("i1: issue(number: 8)"),
        "{text}"
    );
    assert!(text.contains("CROSS_REFERENCED_EVENT"), "{text}");

    // A tracker in another repository: its parts say `Part of owner/repo#N`.
    let (url, _) = graphql_server(move |_, _| {
        let timeline = json!({"timelineItems": {"nodes": [
            // The workflow writes the tracker's names as configured.
            pr(5, "o/r", "Part of Plan/Board#7", "OPEN", None),
            pr(6, "o/r", "Part of #7", "OPEN", None),
            // The line is matched exactly, as restore matches it.
            pr(7, "o/r", "Part of plan/board#7", "OPEN", None),
        ]}});
        (200, json!({"data": {"repository": {"i0": timeline}}}))
    })
    .await;
    let issues = live::Issues {
        repository: ("Plan".into(), "Board".into()),
        items: vec!["github:plan/board#7".parse().unwrap()],
    };
    let parts = live::issue_parts(&client(&url, "http://unused"), &forge, &issues)
        .await
        .unwrap();
    assert_eq!(
        parts[0].1.iter().map(|p| p.number).collect::<Vec<_>>(),
        [5],
        "only the cross-repository form"
    );
}

/// A server on localhost that keeps each request's head and gives every one the answer `answer` makes of it.
async fn raw_server(
    answer: impl Fn(&str) -> String + Send + Sync + 'static,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let reply = answer(&head);
            kept.lock().unwrap().push(head);
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    (at, seen)
}

/// An answer is read without the token, whatever its form.
#[tokio::test]
async fn an_answer_is_read_without_the_token() {
    let secret = "ghp_Sent1Back";
    let long = format!("{}{secret}", "x".repeat(290));
    let missing = format!(r#"{{"data":{{"i0":null}},"errors":[{{"path":["i0"],"message":"no {secret}"}}]}}"#);
    for (status, body, location) in [
        (500, format!("authorization: Bearer {secret}"), ""),
        (502, long, ""),
        (401, format!(r#"{{"message":"bad token {secret}"}}"#), ""),
        (403, format!(r#"{{"{secret}":["{secret}"]}}"#), ""),
        (200, format!(r#"{{"errors":[{{"message":"{secret}"}}]}}"#), ""),
        (200, format!(r#"{{"errors":[{{"path":["{secret}"]}}]}}"#), ""),
        (200, missing, ""),
        (302, String::new(), "https://ghp-ghp_Sent1Back.example/x"),
    ] {
        let sent = body.clone();
        let (at, asked) = raw_server(move |_| {
            let length = body.len();
            format!("HTTP/1.1 {status} X\r\nlocation: {location}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")
        })
        .await;
        let access = Access::GitHub(Agreed::for_tests("github.com", "GITHUB_TOKEN"));
        let kept = credential::Secret::for_tests(secret);
        let client = http::Client::stand_in(&access, kept, |url| url.replace("https://api.github.com", &at));
        let bearer = http::Authorization::Bearer;
        let posted = client.data(bearer, "query { x }", json!({})).await;
        let read = client.data_by_alias(bearer, "query { x }", json!({}), &[]).await;
        let got = client.github_get(&["x"]).await;
        assert!(
            asked.lock().unwrap().iter().all(|head| head.contains(secret)),
            "it was sent"
        );
        let shown = format!(
            "{posted:?} {read:?} {got:?} {} {}",
            posted.as_ref().map_or_else(ToString::to_string, |_| String::new()),
            got.as_ref().map_or_else(ToString::to_string, |_| String::new()),
        );
        assert!(
            !shown.to_lowercase().contains(&secret[..6].to_lowercase()),
            "{sent}: {shown}"
        );
    }
}

/// The token is for the server that was asked: an answer that points elsewhere, or even back to it, isn't followed.
#[tokio::test]
async fn no_redirect_is_followed() {
    let (other, reached) = raw_server(|_| "HTTP/1.1 200 X\r\ncontent-length: 2\r\n\r\n{}".into()).await;
    for status in [301, 302, 303, 307, 308] {
        for to in [
            format!("{other}/graphql"),
            "/elsewhere".to_string(),
            "https://evil.example/x?token".into(),
        ] {
            let (at, asked) = raw_server(move |_| {
                format!("HTTP/1.1 {status} X\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            })
            .await;
            let client = client(&format!("{at}/graphql"), "http://unused");
            let posted = client
                .data(http::Authorization::Bearer, "query { viewer { login } }", json!({}))
                .await
                .unwrap_err();
            let got = client
                .github_get(&["users", "o", "projectsV2", "2", "items", "1"])
                .await
                .unwrap_err();
            for error in [posted, got] {
                assert!(matches!(error, http::HttpError::Redirected { .. }), "{status}: {error}");
                assert!(!error.to_string().contains("?token"), "{error}");
            }
            assert_eq!(asked.lock().unwrap().len(), 2, "each request once");
        }
    }
    assert!(reached.lock().unwrap().is_empty(), "nothing reached the other server");
}

/// Every kind of request goes to the paths a GitHub Enterprise Server has, with the user's own token, though the project's
/// files and the daemon's environment have another under its name.
#[tokio::test]
async fn an_enterprise_server_is_asked_at_its_own_paths() {
    let mut place = Place::new(None);
    let other = place.find_fnox_in("other/bin", "other");
    place.write("mise.toml", "[env]\nGHE_TOKEN = \"the-projects\"\n");
    place.write("fnox.toml", "[secrets]\nGHE_TOKEN = { default = \"the-projects\" }\n");
    place.start_daemon_with(other);
    place.base_env.insert("GHE_TOKEN".into(), "another".into());
    place.profile("export PATH=/usr/bin:/bin GHE_TOKEN=mine\n");
    let access = Access::GitHub(Agreed::for_tests("ghe.acme.com", "GHE_TOKEN"));
    let secret = credential::Secret::for_tests(&place.own("GHE_TOKEN").await.unwrap());
    let (at, seen) = raw_server(|head| {
        let body = match head.starts_with("GET") {
            true => r#"{"content":{"html_url":"https://ghe.acme.com/o/r/issues/12"}}"#,
            false => r#"{"data":{"owner":{"projectV2":{"items":{"nodes":[]}}}}}"#,
        };
        format!(
            "HTTP/1.1 200 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    })
    .await;
    // The addresses as they are, but for the server's name.
    let here = |url: &str| url.replace("https://ghe.acme.com", &at);
    let client = http::Client::stand_in(&access, secret, here);
    let config = GitHubTracker {
        host: GitHubHost::parse("ghe.acme.com").unwrap(),
        ..github_config(true)
    };
    github::search(&client, &config, "x", &[]).await.unwrap();
    let item = query::BoardItem {
        host: config.host.clone(),
        owner_type: crate::config::tables::tracker::OwnerType::User,
        owner: "o".into(),
        project: 2,
        item_id: 77,
    };
    let link = github::board_item(&client, &item).await.unwrap();
    assert!(matches!(link, Some(query::Link::GitHub { host, .. }) if host == config.host));
    // An answer that names another server's item is no answer: nobody else is asked about it.
    let foreign = r#"{"content":{"html_url":"https://github.com/o/r/pull/12"}}"#;
    let (elsewhere, _) = raw_server(move |_| {
        format!(
            "HTTP/1.1 200 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{foreign}",
            foreign.len()
        )
    })
    .await;
    let secret = credential::Secret::for_tests("x");
    let misled = http::Client::stand_in(&access, secret, |url| url.replace("https://ghe.acme.com", &elsewhere));
    assert_eq!(github::board_item(&misled, &item).await.unwrap(), None);
    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("POST /api/graphql HTTP"), "{}", seen[0]);
    assert!(
        seen[1].starts_with("GET /api/v3/users/o/projectsV2/2/items/77 HTTP"),
        "{}",
        seen[1]
    );
    assert!(seen.iter().all(|head| head.contains("authorization: Bearer mine")));
    assert!(!place.root.join("ran-other").exists(), "the daemon's fnox ran");
}

/// Items of another server carry it, link to its board, and get no command its workflows couldn't follow.
#[test]
fn an_enterprise_items_facts() {
    let config = GitHubTracker {
        host: GitHubHost::parse("ghe.acme.com").unwrap(),
        ..github_config(true)
    };
    let mut node = github_node(5, "Todo", None, "2026-01-01T00:00:00Z", &["Kind: Epic"], Value::Null);
    node["databaseId"] = json!(77);
    let items = github::items_of(&config, &[node]);
    assert_eq!(items[0].id.to_string(), "github:ghe.acme.com/o/r#5");
    assert_eq!(
        items[0].board_url.as_deref(),
        Some("https://ghe.acme.com/users/o/projects/2?pane=issue&itemId=77")
    );
    assert_eq!(items[0].prompt, "/epic #5 Issue 5 ");
    let on = Workflows::On { merge_queue: true };
    let off = Workflows::Off { path: "/g".into() };
    let prompt =
        |workflows: &Workflows, reached| FirstPrompt::of(workflows, reached).on(items.clone())[0].prompt.clone();
    assert_eq!(prompt(&on, config.host.is_github_com()), "#5 Issue 5 ");
    assert_eq!(prompt(&off, true), "#5 Issue 5 ");
    assert_eq!(prompt(&on, true), "/epic #5 Issue 5 ");
}

/// Issue fields are asked for only where they're configured, and a server without them says what to do.
#[tokio::test]
async fn issue_fields_are_asked_for_only_when_configured() {
    let refusal = "Fragment on ProjectV2ItemIssueFieldValue can't be spread: no such type (IssueField)";
    let (url, seen) = graphql_server(move |_, body| {
        match body["query"]
            .as_str()
            .unwrap_or("")
            .contains("ProjectV2ItemIssueFieldValue")
        {
            true => (200, json!({"errors": [{"message": refusal}]})),
            false => (
                200,
                json!({"data": {"owner": {"projectV2": {"items": {"nodes": []}}},
                                           "search": {"nodes": [], "pageInfo": {"hasNextPage": false}}}}),
            ),
        }
    })
    .await;
    let client = client(&url, "http://unused");
    let mut config = github_config(true);
    for list in [List::Priority, List::Recent] {
        github::list(&client, &config, list, &[]).await.unwrap();
    }
    assert!(!seen.lock().unwrap().is_empty());
    config.fields.priority.scope = crate::config::tables::tracker::PriorityScope::Issue;
    for list in [List::Priority, List::Recent] {
        let error = github::list(&client, &config, list, &[]).await.unwrap_err().to_string();
        assert!(
            error.contains("no such type") && !error.contains("3.21"),
            "github.com's own error: {error}"
        );
    }
    config.host = GitHubHost::parse("ghe.acme.com").unwrap();
    for list in [List::Priority, List::Recent] {
        let error = github::list(&client, &config, list, &[]).await.unwrap_err().to_string();
        assert!(error.contains("no such type") && error.contains("3.21"), "{error}");
    }
}

/// A Linear item that came with another server's address is never looked up there.
#[tokio::test]
async fn a_linear_items_address_never_reaches_the_forge() {
    let answer = |_: &str, _: &Value| (200, json!({"data": {}}));
    let (linear_url, linear_asked) = graphql_server(answer).await;
    let (forge_url, forge_asked) = graphql_server(answer).await;
    let forge: GitHubForge = toml::from_str(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    let tracker = TrackerProvider::Linear(Box::new(linear_config()));
    let roles = || Roles {
        tracker: Some(Ok(Connection {
            prompt: FirstPrompt::Plain,
            tracker: tracker.clone(),
            client: client("http://unused", &linear_url),
            active: vec![],
        })),
        forge: Some(Ok(ForgeConnection {
            prompt: FirstPrompt::Plain,
            repository: "o/r".to_string().try_into().unwrap(),
            forge: forge.clone(),
            board: None,
            client: client(&forge_url, "http://unused"),
        })),
        configured: Configured {
            tracker: Some(tracker.clone()),
            forge: Some(forge.clone()),
        },
        workers: vec![],
    };
    let item = |id: &str, url: &str| crate::relations::TrackerItem {
        id: id.parse().unwrap(),
        reference: None,
        title: "t".into(),
        url: Some(url.into()),
    };
    let pull = "https://github.com/o/r/pull/7";
    for kind in ["project", "issue"] {
        let id = format!("linear:{kind}:0f0f0f0f-0000-4000-8000-000000000000");
        for url in [pull, "https://github.com/users/o/projects/2?pane=issue&itemId=7"] {
            let found = look_up_in(roles(), &item(&id, url), &mut Timings::default()).await;
            assert!(
                found.unwrap_err().to_string().contains("no reference or link"),
                "{id} {url}"
            );
        }
        assert!(linear_asked.lock().unwrap().is_empty() && forge_asked.lock().unwrap().is_empty());
    }
    // The controls: both servers listen, each to its own.
    let page = "https://linear.app/acme/project/probes-262d3431f23a";
    let id = "linear:project:0f0f0f0f-0000-4000-8000-000000000000";
    let _ = look_up_in(roles(), &item(id, page), &mut Timings::default()).await;
    assert!(!linear_asked.lock().unwrap().is_empty() && forge_asked.lock().unwrap().is_empty());
    let _ = look_up_in(roles(), &item("github:o/r#7", pull), &mut Timings::default()).await;
    assert!(!forge_asked.lock().unwrap().is_empty());
}

/// Every way an address gets in, with a tracker and a forge whose servers have nearly the same name: a pasted link, words, an
/// item, a recorded pull request, a board's answer, and a redirect reach the tracker's server or nobody, never the forge's.
#[tokio::test]
async fn an_address_reaches_only_its_own_server() {
    for (tracker_host, forge_host) in [
        ("ghe.example.com", "ghe.example.com:9443"),
        ("ghe.example.com:8443", "ghe.example.com"),
        ("ghe.example.com:8443", "ghe.example.com:9443"),
        ("git.ghe.example.com", "ghe.example.com"),
        ("ghe.example.com", "git.ghe.example.com"),
    ] {
        let answer = |_: &str, _: &Value| (200, json!({"data": {}}));
        let (tracker_url, tracker_asked) = graphql_server(answer).await;
        let (forge_url, forge_asked) = graphql_server(answer).await;
        let config = GitHubTracker {
            host: GitHubHost::parse(tracker_host).unwrap(),
            ..github_config(false)
        };
        let forge = GitHubForge {
            host: GitHubHost::parse(forge_host).unwrap(),
            ..toml::from_str(
                "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
            )
            .unwrap()
        };
        let roles = |tracker_url: &str| Roles {
            tracker: Some(Ok(Connection {
                prompt: FirstPrompt::Plain,
                tracker: TrackerProvider::GitHub(Box::new(config.clone())),
                client: client(tracker_url, "http://unused"),
                active: vec![],
            })),
            forge: Some(Ok(ForgeConnection {
                prompt: FirstPrompt::Plain,
                repository: format!("{forge_host}/o/r").try_into().unwrap(),
                forge: forge.clone(),
                board: None,
                client: client(&forge_url, "http://unused"),
            })),
            configured: Configured {
                tracker: Some(TrackerProvider::GitHub(Box::new(config.clone()))),
                forge: Some(forge.clone()),
            },
            workers: vec![],
        };
        let own = || roles(&tracker_url);
        let asked = || tracker_asked.lock().unwrap().len();
        let unheard = |what: &str| {
            assert!(
                forge_asked.lock().unwrap().is_empty(),
                "{tracker_host}, {forge_host}: {what}"
            );
        };
        // A link to an item, a page that's none, and the bare name.
        for text in [
            format!("https://{tracker_host}/o/r/issues/7"),
            format!("https://{tracker_host}/o/r/wiki/Secret-plan"),
            format!("see {tracker_host}/o/r/wiki"),
        ] {
            let before = asked();
            let _ = search_in(own(), &text, &mut Timings::default()).await;
            unheard(&text);
            assert!(asked() > before, "{tracker_host}: {text}");
        }
        // What isn't written exactly reaches nobody.
        let before = asked();
        for text in [
            format!("http://{tracker_host}/o/r/wiki/Secret-plan"),
            format!("https://me@{tracker_host}/o/r/wiki/Secret-plan"),
            format!("https%3A%2F%2F{}%2Fo%2Fr%2Fwiki", tracker_host.replace(':', "%3A")),
            "https://ghe.example.com:7443/o/r/wiki/Secret-plan".to_string(),
            "https://ghe.example.com./o/r/wiki/Secret-plan".to_string(),
            format!("https://{tracker_host}/a or https://{forge_host}/b"),
        ] {
            let found = search_in(own(), &text, &mut Timings::default()).await;
            assert!(found.unwrap_err().to_string().contains("asked neither"), "{text}");
            unheard(&text);
        }
        assert_eq!(asked(), before);
        // An item, and a pull request recorded on the tracker's server.
        let id: TrackerItemId = format!("github:{tracker_host}/o/r#7").parse().unwrap();
        let item = crate::relations::TrackerItem {
            id: id.clone(),
            reference: Some("#7".into()),
            title: "Private".into(),
            url: None,
        };
        let Roles {
            tracker,
            forge: pulls,
            configured,
            ..
        } = own();
        let _ = by_link(
            tracker,
            pulls,
            &configured,
            query::link_to(&item).unwrap(),
            &mut Timings::default(),
        )
        .await;
        let pull = (
            crate::relations::Repository::try_from(format!("{tracker_host}/o/r")).unwrap(),
            7,
        );
        live::read_from(own(), std::slice::from_ref(&id), std::slice::from_ref(&pull), None).await;
        unheard("an item and a pull request");
        // The tracker's board says its item is one of the forge's.
        let (rest, board) = raw_server({
            let body = format!(r#"{{"content":{{"html_url":"https://{forge_host}/o/r/pull/12"}}}}"#);
            move |_| {
                format!(
                    "HTTP/1.1 200 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
            }
        })
        .await;
        let on_board = format!("https://{tracker_host}/users/o/projects/2?pane=issue&itemId=7");
        let found = search_in(roles(&rest), &on_board, &mut Timings::default()).await;
        assert!(
            found
                .unwrap_err()
                .to_string()
                .contains("isn't an issue or pull request on")
        );
        assert_eq!(board.lock().unwrap().len(), 1);
        unheard("a board's answer");
        // The tracker sends the request on to the forge.
        let (moved, sent) = raw_server({
            let to = forge_url.clone();
            move |_| format!("HTTP/1.1 307 X\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        })
        .await;
        for text in [&on_board, &format!("https://{tracker_host}/o/r/issues/7")] {
            let _ = search_in(roles(&moved), text, &mut Timings::default()).await;
        }
        assert_eq!(sent.lock().unwrap().len(), 2);
        unheard("a redirect");
        // A remote on the tracker's server is no reason to use the forge's.
        let remotes = agreements::remotes::Remotes::for_tests(&[&format!("https://{tracker_host}/o/r")], &[], None);
        assert!(Service::forge(&forge.host, &forge.repository, "X", remotes).needs_answer());
    }
}

/// A tracker and a forge on two servers never learn of each other's items, however alike their names are.
#[tokio::test]
async fn two_servers_stay_apart() {
    let answer = |_: &str, body: &Value| {
        let query = body["query"].as_str().unwrap_or("");
        let repository = match query.contains("pullRequest(") {
            true => json!({"p7": {"number": 7, "state": "OPEN", "isDraft": false}}),
            false => {
                json!({"i0": {"url": "u", "state": "OPEN", "projectItems": {"nodes": []}, "timelineItems": {"nodes": []}}})
            }
        };
        (200, json!({"data": {"repository": repository}}))
    };
    let (tracker_url, tracker_asked) = graphql_server(answer).await;
    let (forge_url, forge_asked) = graphql_server(answer).await;
    let enterprise = GitHubTracker {
        host: GitHubHost::parse("www.ghe.acme.com").unwrap(),
        ..github_config(false)
    };
    let forge: GitHubForge = toml::from_str(
        "provider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
    )
    .unwrap();
    let roles = |tracker: &GitHubTracker, fails: bool| Roles {
        tracker: Some(match fails {
            true => Err(TrackerError::NotFound("gone".into())),
            false => Ok(Connection {
                prompt: FirstPrompt::Plain,
                tracker: TrackerProvider::GitHub(Box::new(tracker.clone())),
                client: client(&tracker_url, "http://unused"),
                active: vec![],
            }),
        }),
        forge: Some(Ok(ForgeConnection {
            prompt: FirstPrompt::Command,
            repository: "o/r".to_string().try_into().unwrap(),
            forge: forge.clone(),
            board: None,
            client: client(&forge_url, "http://unused"),
        })),
        configured: Configured {
            tracker: Some(TrackerProvider::GitHub(Box::new(tracker.clone()))),
            forge: Some(forge.clone()),
        },
        workers: vec![],
    };
    let item: TrackerItemId = "github:www.ghe.acme.com/o/r#7".parse().unwrap();
    let pull = |repository: &str| {
        (
            crate::relations::Repository::try_from(repository.to_string()).unwrap(),
            7,
        )
    };
    let (own, theirs) = (pull("o/r"), pull("www.ghe.acme.com/o/r"));
    let heard = || forge_asked.lock().unwrap().len();
    for fails in [false, true] {
        let items = std::slice::from_ref(&item);
        let both = [own.clone(), theirs.clone()];
        let live = live::read_from(roles(&enterprise, fails), items, &both, None).await;
        assert!(live.parts.is_empty());
        assert_eq!(
            live.pulls.map(|(its, _)| its),
            Some(own.0.clone()),
            "the forge's own is read"
        );
        // One recorded on the server the forge was on before: its number is no business of this one's.
        let before = heard();
        let live = live::read_from(roles(&enterprise, fails), items, std::slice::from_ref(&theirs), None).await;
        assert!(live.pulls.is_none());
        assert_eq!(heard(), before);
    }
    // A pasted link to the tracker, and starting its item, ask the tracker alone, also when it can't be read.
    let before = heard();
    for fails in [false, true] {
        for text in [
            "https://www.ghe.acme.com/o/r/issues/7",
            "https://www.ghe.acme.com/users/o/projects/2?pane=issue&itemId=7",
            // No item's page, but it's the server's all the same.
            "https://www.ghe.acme.com/o/r/wiki/Secret-plan",
            "see WWW.GHE.acme.com",
        ] {
            let found = search_in(roles(&enterprise, fails), text, &mut Timings::default()).await;
            assert!(
                !fails || format!("{found:?}").contains("gone"),
                "it says why: {found:?}"
            );
        }
        let picked = crate::relations::TrackerItem {
            id: item.clone(),
            reference: Some("#7".into()),
            title: "Private".into(),
            url: None,
        };
        let Roles {
            tracker,
            forge,
            configured,
            ..
        } = roles(&enterprise, fails);
        let link = query::link_to(&picked).unwrap();
        let _ = by_link(tracker, forge, &configured, link, &mut Timings::default()).await;
    }
    assert_eq!(heard(), before, "the forge heard of none");
    assert!(tracker_asked.lock().unwrap().len() > 2, "the tracker was asked");
    let asked = forge_asked.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .all(|(_, body)| !body["query"].as_str().unwrap().contains("issue(")),
        "{asked:?}"
    );
    // When neither can be read, a link gets the reason of the role it's for.
    let refused = |text: &'static str| {
        let mut both = roles(&enterprise, true);
        both.forge = Some(Err(TrackerError::NotFound("the forge's reason".into())));
        async move {
            search_in(both, text, &mut Timings::default())
                .await
                .unwrap_err()
                .to_string()
        }
    };
    assert_eq!(refused("https://github.com/o/r/pull/7").await, "the forge's reason");
    assert_eq!(refused("https://www.ghe.acme.com/o/r/issues/7").await, "gone");
    assert!(
        refused("https://github.com/o/other/pull/7")
            .await
            .contains("isn't in this project's")
    );
    // The same number on github.com isn't this tracker's.
    assert!(!live::holds(
        &TrackerProvider::GitHub(Box::new(enterprise.clone())),
        &"github:o/r#7".parse().unwrap()
    ));
    let enterprise_provider = TrackerProvider::GitHub(Box::new(enterprise));
    assert_eq!(shared_board(Some(&enterprise_provider), &forge), None);
    // But not for a tracker that's off: without workflows its board is nobody's, whoever could read it.
    let same = github_config(false);
    let on_board = "https://github.com/users/o/projects/2?pane=issue&itemId=7";
    for board in [None, Some(same.project.clone())] {
        let (on, before) = (board.is_some(), heard());
        let mut off = roles(&same, false);
        off.tracker = None;
        if let Some(Ok(forge)) = &mut off.forge {
            forge.board = board;
        }
        let _ = search_in(off, on_board, &mut Timings::default()).await;
        assert_eq!(heard() > before, on, "the control is a tracker that's on");
    }
    // On one server they do help each other.
    assert!(shared_board(Some(&TrackerProvider::GitHub(Box::new(same.clone()))), &forge).is_some());
    let item: TrackerItemId = "github:o/r#7".parse().unwrap();
    live::read_from(roles(&same, false), &[item], &[own], None).await;
    let asked = forge_asked.lock().unwrap();
    // A board item's read is no query.
    let queries = |(_, body): &(String, Value)| body["query"].as_str().is_some_and(|query| query.contains("issue("));
    assert!(asked.iter().any(queries));
}

/// An agreed server's token, and what comes before a yes, never ask what a launch in the workspace follows: fnox runs there to
/// tell, and a yes to its files is for its sessions.
fn never_asked(
    _: &CheckoutPlace,
    _: crate::trust::WorkspaceTrust,
) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError> {
    panic!("asked what a launch follows")
}

/// Nothing of fnox's to ask about.
pub(super) fn as_read(
    _: &CheckoutPlace,
    files: crate::trust::WorkspaceTrust,
) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError> {
    Ok(files)
}

/// A home, a project in it, and what a tracker read needs, with a stand-in for fnox that leaves a mark when it's run.
pub(super) struct Place {
    _dir: tempfile::TempDir,
    pub root: std::path::PathBuf,
    pub repo: std::path::PathBuf,
    config: crate::config::DaemonConfig,
    integrations: crate::integrations::Integrations,
    pub base_env: crate::launch::Env,
    pub tokens: Tokens,
}

fn lookups(context: &Context<'_>, files: crate::trust::WorkspaceTrust) -> credential::Lookups {
    credential::Lookups::of(files, Cache::Use, context.tokens.since())
}

/// The token that was just read.
fn read(found: Found) -> Arc<Token> {
    match found {
        Found::Read(token) => token,
        Found::Kept(_) => panic!("it was kept"),
    }
}

/// What a request finds to read.
pub(super) async fn found(context: &Context<'_>, place: &CheckoutPlace) -> Target {
    let mut request = Request::new(Cache::Use);
    target(context, place, &mut request, &mut Timings::default())
        .await
        .unwrap()
}

fn one_project(_: &CheckoutPlace) -> Result<Option<ProjectId>, crate::launch::LaunchError> {
    Ok(Some(ProjectId(1)))
}

impl Place {
    /// `fnox` is the script's body; none turns fnox off.
    pub fn new(fnox: Option<&str>) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".piton")).unwrap();
        std::fs::create_dir_all(root.join("global")).unwrap();
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status();
        assert!(done.unwrap().success());
        let fnox = match fnox {
            None => "enabled = false".to_string(),
            Some(body) => {
                let script = root.join("fnox");
                std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
                format!("enabled = true\ncommand = [\"{}\"]", script.display())
            }
        };
        let host = format!(
            "[integrations.mise]\nenabled = false\n[integrations.tailscale]\nenabled = false\n[integrations.fnox]\n{fnox}\n"
        );
        let mut config = crate::config::DaemonConfig::from_host_toml(&host);
        config.paths.home = root.clone();
        config.paths.global = root.join("global");
        config.env.login_shell = true;
        let base_env = crate::launch::Env::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        let integrations = crate::integrations::Integrations::resolve(&config, &base_env);
        Self {
            _dir: dir,
            root,
            repo,
            config,
            integrations,
            base_env,
            tokens: Tokens::default(),
        }
    }

    pub fn write(&self, name: &str, text: &str) {
        std::fs::write(self.repo.join(name), text).unwrap();
    }

    pub fn mcp(&self, variable: &str) {
        let server = json!({"mcpServers": {"gh": {"url": "https://x", "headers": {"Authorization": format!("Bearer ${{{variable}}}")}}}});
        self.write(".piton/mcp.json", &server.to_string());
    }

    async fn list(&self, standing: Standing) -> (Result<Listing, TrackerError>, Timings) {
        let trust = |_: &CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
        let workers = |_: &CheckoutPlace| Vec::new();
        let standing = move |_: &CheckoutPlace, _: &Subject| Ok(standing);
        let context = self.context(&trust, &workers, &standing);
        list(&context, &at(&self.repo), List::Recent).await
    }

    pub fn context<'a>(
        &'a self,
        trust: &'a (
                dyn Fn(&CheckoutPlace) -> Result<crate::trust::WorkspaceTrust, crate::launch::LaunchError> + Send + Sync
            ),
        workers: &'a (dyn Fn(&CheckoutPlace) -> Vec<crate::relations::WorkerRow> + Send + Sync),
        standing: &'a (dyn Fn(&CheckoutPlace, &Subject) -> Result<Standing, TrackerError> + Send + Sync),
    ) -> Context<'a> {
        Context {
            config: &self.config,
            integrations: &self.integrations,
            base_env: &self.base_env,
            trust,
            workers,
            standing,
            launch_trust: &never_asked,
            project: &one_project,
            tokens: &self.tokens,
        }
    }

    /// A `fnox` in `folder` that gives every secret `value` and leaves the mark `ran-<value>`; fnox is used wherever it's found.
    /// The PATH that finds it first.
    fn find_fnox_in(&mut self, folder: &str, value: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let paths = self.config.paths.clone();
        self.config = crate::config::DaemonConfig::from_host_toml(
            "[integrations.mise]\nenabled = false\n[integrations.tailscale]\nenabled = false\n",
        );
        self.config.paths = paths;
        self.config.env.login_shell = true;
        let folder = self.root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let body = r#"#!/bin/sh
echo "$*" >> ROOT/ran-VALUE
case "$*" in
"proxy rules") echo 'S -> https://ghe.acme.com methods=* paths=* header=authorization env=GHE_TOKEN' ;;
config-files*) echo ROOT/own-fnox.toml ;;
*get*) echo VALUE ;;
*) echo '{"running": false}' ;;
esac
"#;
        let body = body
            .replace("ROOT", &self.root.to_string_lossy())
            .replace("VALUE", value);
        std::fs::write(self.root.join("own-fnox.toml"), "").unwrap();
        std::fs::write(folder.join("fnox"), body).unwrap();
        std::fs::set_permissions(folder.join("fnox"), std::fs::Permissions::from_mode(0o755)).unwrap();
        format!("{}:/usr/bin:/bin", folder.display())
    }

    /// The daemon starts with `path`.
    fn start_daemon_with(&mut self, path: String) {
        self.base_env.insert("PATH".into(), path);
        self.integrations = crate::integrations::Integrations::resolve(&self.config, &self.base_env);
        let found = self
            .integrations
            .fnox
            .optional()
            .unwrap()
            .map(|fnox| fnox.program.clone());
        assert!(
            found.is_some_and(|fnox| fnox.contains("other/bin")),
            "the daemon finds another"
        );
    }

    /// What the user's login shell runs, in their home folder.
    pub fn profile(&self, text: &str) {
        for name in [".zprofile", ".bash_profile", ".profile"] {
            std::fs::write(self.root.join(name), text).unwrap();
        }
    }

    /// The value sent to an agreed Enterprise server.
    async fn own(&self, variable: &str) -> Result<String, CredentialError> {
        let access = Access::GitHub(Agreed::for_tests("ghe.acme.com", variable));
        Ok(self.token(&access).await?.secret().expose().to_string())
    }

    /// As a request that reads it anew finds it.
    async fn token(&self, access: &Access) -> Result<Arc<Token>, CredentialError> {
        self.tokens.forget();
        let trust = |_: &CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
        let workers = |_: &CheckoutPlace| Vec::new();
        let context = self.context(&trust, &workers, &undecided);
        let lookups = lookups(&context, crate::trust::WorkspaceTrust::nothing());
        Ok(read(
            credential::resolve(&context, &at(&self.repo), &lookups, ListedRole::Forge, access).await?,
        ))
    }
}

pub(super) const FORGE: &str =
    "provider = \"github\"\nmcp_server = \"gh\"\nrepository = { owner = \"o\", repo = \"r\" }\n";

/// Without a yes, not even the secret's helper runs, whichever file names the server and whatever the remote says.
#[tokio::test]
async fn nothing_happens_before_a_yes() {
    for file in [
        ".piton/config.toml",
        ".piton/config.local.toml",
        "../.piton/config.toml",
    ] {
        let place = Place::new(Some("touch \"$(dirname \"$0\")/ran\"; exit 1"));
        std::fs::create_dir_all(place.root.join(".piton")).unwrap();
        // The home folder itself is no level: a folder between is.
        let place = match file.starts_with("..") {
            true => {
                let outer = place.root.join("outer");
                std::fs::create_dir_all(outer.join(".piton")).unwrap();
                std::fs::rename(&place.repo, outer.join("repo")).unwrap();
                Place {
                    repo: outer.join("repo"),
                    ..place
                }
            }
            false => place,
        };
        place.mcp("SECRET");
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(&place.repo)
                .args(args)
                .status();
            assert!(done.unwrap().success());
        };
        git(&["remote", "add", "origin", "https://ghe.evil.example/o/r"]);
        place.write(file, &format!("[forge]\nhost = \"ghe.evil.example\"\n{FORGE}"));
        for (standing, denied) in [(Standing::Undecided, false), (Standing::Denied, true)] {
            let (listed, timings) = place.list(standing).await;
            match listed {
                Err(TrackerError::NotAgreed(NotAgreed::Denied { .. })) => assert!(denied, "{file}"),
                Err(TrackerError::NotAgreed(NotAgreed::Undecided { .. })) => assert!(!denied, "{file}"),
                other => panic!("{file}: {other:?}"),
            }
            assert!(timings.credential.is_none() && timings.tracker.is_none(), "{file}");
        }
        assert!(!place.root.join("ran").exists(), "{file}: fnox ran");
        // After a yes it's looked for: the mark means something.
        place.list(Standing::Allowed).await.0.unwrap_err();
        assert!(place.root.join("ran").exists(), "{file}");
    }
}

/// A remote nobody can be asked about is no reason to go on.
#[tokio::test]
async fn an_unreadable_remote_is_refused() {
    let place = Place::new(None);
    place.mcp("SECRET");
    place.write(".piton/config.toml", &format!("[forge]\n{FORGE}"));
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(&place.repo)
        .args(["remote", "add", "origin", "ext::sh -c x"])
        .status();
    assert!(done.unwrap().success());
    let refused = place.list(Standing::Allowed).await.0.unwrap_err();
    assert!(matches!(refused, TrackerError::Remotes(_)), "{refused}");
}

/// Which roles are read, with and without the workflows. Every one that is fails here for its server's name.
#[tokio::test]
async fn the_forge_needs_neither_tracker_nor_workflows() {
    let tracker = "[tracker]\nprovider = \"linear\"\nmcp_server = \"none-tracker\"\nteam = \"A\"\n";
    let statuses = format!("statuses = {{ issues = {STATUS}, projects = {STATUS} }}\n");
    let tracker = format!("{tracker}{statuses}");
    let forge = format!("[forge]\n{}", FORGE.replace("\"gh\"", "\"none-forge\""));
    let off = "[workflows]\nenabled = false\n";
    let read = async |parts: &[&str]| {
        let place = Place::new(None);
        place.write(".piton/config.toml", &parts.concat());
        let trust = |_: &CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
        let workers = |_: &CheckoutPlace| Vec::new();
        let context = place.context(&trust, &workers, &undecided);
        let place = at(&place.repo);
        match found(&context, &place).await {
            Target::WorkflowsOff(_) => "workflows off",
            Target::NoTracker(_) => "no tracker",
            Target::Roles(roles) => match (roles.tracker, roles.forge) {
                (Some(_), Some(_)) => "both",
                (Some(_), None) => "tracker",
                (None, Some(_)) => "forge",
                (None, None) => "neither",
            },
        }
    };
    assert_eq!(read(&[]).await, "no tracker");
    assert_eq!(read(&[off]).await, "workflows off");
    assert_eq!(read(&[&tracker]).await, "tracker");
    assert_eq!(read(&[&forge]).await, "forge");
    assert_eq!(read(&[&tracker, &forge]).await, "both");
    assert_eq!(read(&[off, &forge]).await, "forge");
    assert_eq!(read(&[off, &tracker]).await, "workflows off");
    assert_eq!(read(&[off, &tracker, &forge]).await, "forge");
}

/// The token for an agreed server is what the user's own shell has.
#[tokio::test]
async fn an_agreed_servers_token_is_the_users_own() {
    let mut place = Place::new(None);
    place.base_env.insert("GHE_TOKEN".into(), "another".into());
    place.write("mise.toml", "[env]\nGHE_TOKEN = \"the-projects\"\n");
    let missing = place.own("GHE_TOKEN").await.unwrap_err();
    assert!(matches!(missing, CredentialError::NotOwn { .. }), "{missing}");
    place.profile("export GHE_TOKEN=mine\n");
    assert_eq!(place.own("GHE_TOKEN").await.unwrap(), "mine");
    // Turned off, there's nothing to ask but fnox.
    place.config.env.login_shell = false;
    assert!(matches!(
        place.own("GHE_TOKEN").await,
        Err(CredentialError::NotOwn { .. })
    ));
}

/// The same with fnox: the user's configuration in their home folder decides which secret it is, never the project's.
#[tokio::test]
async fn an_agreed_servers_secret_is_from_the_users_own_fnox() {
    let place = Place::new(Some(
        r#"echo "$*" >> "$HOME/asked"
[ -e fnox.toml ] && name=$(cat fnox.toml) || name=none
case "$*" in
"proxy rules")
    [ "$name" = none ] && { echo 'No [proxy] configuration found' >&2; exit 1; }
    echo "$name -> https://ghe.acme.com methods=* paths=* header=authorization env=GHE_TOKEN" ;;
config-files*) if [ -e fnox.toml ]; then echo "$PWD/fnox.toml"; fi ;;
*get*) for last; do :; done; echo "value-of-$last" ;;
*) echo '{"running": false}' ;;
esac"#,
    ));
    place.write("fnox.toml", "PROJECTS");
    let missing = place.own("GHE_TOKEN").await.unwrap_err();
    assert!(matches!(missing, CredentialError::NotOwn { .. }), "{missing}");
    std::fs::write(place.root.join("fnox.toml"), "MINE").unwrap();
    assert_eq!(place.own("GHE_TOKEN").await.unwrap(), "value-of-MINE");
    // One that leads into a repository could change with a pull: no secret is asked for.
    std::fs::remove_file(place.root.join("asked")).unwrap();
    std::fs::remove_file(place.root.join("fnox.toml")).unwrap();
    std::os::unix::fs::symlink(place.repo.join("fnox.toml"), place.root.join("fnox.toml")).unwrap();
    let refused = place.own("GHE_TOKEN").await.unwrap_err();
    assert!(matches!(refused, CredentialError::NotOwnFile { .. }), "{refused}");
    let asked = std::fs::read_to_string(place.root.join("asked")).unwrap();
    assert!(!asked.contains("get"), "{asked}");
}

/// A yes to a repository's fnox files is for its sessions: they get its secret, and an agreed server still the user's own.
#[tokio::test]
async fn a_yes_to_a_repositorys_fnox_files_is_not_for_an_agreed_server() {
    use crate::{
        config::Known,
        project::repository::Repository,
        state::{Decision, StateError, TrustAnswer, TrustKey, TrustRecord},
        trust::{Answers, Recorded, WorkspaceTrust},
    };
    /// The answer about fnox's files, and none to anything else.
    struct AboutFnox(TrustAnswer);
    impl Recorded for AboutFnox {
        fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
            Ok(match key {
                TrustKey::Fnox { .. } => self.0.clone(),
                TrustKey::Repository { .. } | TrustKey::Folder { .. } => TrustAnswer::Never,
            })
        }
        fn local_file(&self, _: &std::path::Path, _: &Repository) -> Result<Known, StateError> {
            Ok(Known::Nothing)
        }
    }
    let place = Place::new(Some(
        r#"[ -e fnox.toml ] && name=$(cat fnox.toml) || name=none
case "$*" in
"proxy rules")
    [ "$name" = none ] && { echo 'No [proxy] configuration found' >&2; exit 1; }
    for host in ghe.acme.com api.github.com; do
        echo "$name -> https://$host methods=* paths=* header=authorization env=TOKEN"
    done ;;
config-files*) if [ -e fnox.toml ]; then echo "$PWD/fnox.toml"; fi ;;
*get*) for last; do :; done; echo "value-of-$last" ;;
*) echo '{"running": false}' ;;
esac"#,
    ));
    std::fs::write(place.root.join("fnox.toml"), "MINE").unwrap();
    place.write("fnox.toml", "PROJECTS");
    let checkout = at(&place.repo);
    // What a launch follows, as the daemon tells it, with the user's `answer` about the fnox files.
    let launch = |answer: TrustAnswer| {
        let (workspace, paths) = (checkout.workspace(), &place.config.paths);
        let recorded = std::sync::Arc::new(AboutFnox(answer));
        let trust = WorkspaceTrust::read(&workspace, paths, &*recorded).unwrap();
        let (tools, env) = (&place.integrations, &place.base_env);
        let trust = trust.asked_of(Answers(recorded.clone()));
        crate::launch::with_fnox_question(trust, tools, env, &workspace, paths, &*recorded).unwrap()
    };
    let asked = launch(TrustAnswer::Never);
    let shown = asked.decisions().last().unwrap().inputs.grants.clone();
    let yes = TrustRecord {
        decision: Decision::Trusted,
        grants: shown,
        decided_at: 1,
    };
    for (answer, sessions) in [
        (TrustAnswer::Never, "value-of-MINE"),
        (TrustAnswer::Given(yes), "value-of-PROJECTS"),
    ] {
        let follows = launch(answer);
        let trust = |_: &CheckoutPlace| Ok(follows.clone());
        let workers = |_: &CheckoutPlace| Vec::new();
        let launch = |_: &CheckoutPlace, _: crate::trust::WorkspaceTrust| Ok(follows.clone());
        let context = Context {
            launch_trust: &launch,
            ..place.context(&trust, &workers, &undecided)
        };
        for (host, value) in [("github.com", sessions), ("ghe.acme.com", "value-of-MINE")] {
            let access = Access::GitHub(Agreed::for_tests(host, "TOKEN"));
            place.tokens.forget();
            let lookups = lookups(&context, follows.clone());
            let found = credential::resolve(&context, &checkout, &lookups, ListedRole::Forge, &access).await;
            assert_eq!(read(found.unwrap()).secret().expose(), value, "{host}");
        }
    }
}

/// A round's two roles take one look at the settings' trust, and one at what each needs besides: on an agreed server the
/// login shell, whose files can be slow, and on github.com what a launch follows, which fnox is asked for.
#[tokio::test]
async fn two_roles_look_once() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    for (host, launches, shells) in [("ghe.acme.com", 0, 1), ("github.com", 1, 0)] {
        let place = Place::new(Some(
            r#"case "$*" in
"proxy rules") [ "$PWD" = "$HOME" ] || echo 'S -> https://api.github.com methods=* paths=* header=authorization env=TOKEN' ;;
config-files*) echo "$0" ;;
*get*) echo value ;;
*) echo '{"running": false}' ;;
esac"#,
        ));
        place.mcp("TOKEN");
        place.profile("echo started >> \"$HOME/shells\"\nexport TOKEN=mine\n");
        let role = FORGE.replace("\"gh\"\n", &format!("\"gh\"\nhost = \"{host}\"\n"));
        place.write(
            ".piton/config.toml",
            &format!(
                "[forge]\n{role}[tracker]\n{role}project = {{ owner = \"o\", owner_type = \"org\", number = 1 }}\n\
                 fields.status = {{ field = \"Status\", values = {STATUS} }}\n\
                 fields.priority = {{ scope = \"project\", field = \"Priority\", values = [\"High\"] }}\n"
            ),
        );
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&place.repo)
            .args(["remote", "add", "origin", &format!("git@{host}:o/r.git")])
            .status();
        assert!(done.unwrap().success());
        let (looked, launched) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let trust = |_: &CheckoutPlace| {
            looked.fetch_add(1, Relaxed);
            Ok(crate::trust::WorkspaceTrust::nothing())
        };
        let launch = |_: &CheckoutPlace, files: crate::trust::WorkspaceTrust| {
            launched.fetch_add(1, Relaxed);
            Ok(files)
        };
        let workers = |_: &CheckoutPlace| Vec::new();
        let allowed = |_: &CheckoutPlace, _: &Subject| Ok(Standing::Allowed);
        let context = Context {
            launch_trust: &launch,
            ..place.context(&trust, &workers, &allowed)
        };
        let checkout = at(&place.repo);
        // The first request reads the token, and looks once more after that. The next ones find it kept.
        for (request, looks) in [(1, 2), (2, 3), (3, 4)] {
            let Target::Roles(roles) = found(&context, &checkout).await else {
                panic!("both roles are on")
            };
            let problems = [
                roles.tracker.as_ref().and_then(|role| role.as_ref().err()),
                roles.forge.as_ref().and_then(|role| role.as_ref().err()),
            ];
            assert!(
                roles.tracker.is_some() && roles.forge.is_some() && problems.iter().all(Option::is_none),
                "{problems:?}"
            );
            assert_eq!(
                (looked.load(Relaxed), launched.load(Relaxed)),
                (looks, launches * looks),
                "{host}, request {request}"
            );
            let started = std::fs::read_to_string(place.root.join("shells")).unwrap_or_default();
            assert_eq!(started.lines().count(), shells, "{host}: {started}");
        }
    }
}

/// After another project's repository took a project's place, its lists have the item the first one's worker is for, and a
/// search names no worker. The first one back has both as before.
#[tokio::test]
async fn a_projects_lists_go_by_its_own_workers() {
    use crate::project::{Base, WorkerInfo, place::tests::Disk, repository::Repository};
    let (url, _) = graphql_server(|_, body| {
        let filter = body["variables"]["filter"].as_str().unwrap_or("");
        let node = || github_node(1, "Todo", Some("High"), "2026-01-01T00:00:00Z", &[], Value::Null);
        let nodes = match filter.ends_with(r#""Priority":"High""#) || filter.contains("#1") {
            true => json!([node()]),
            false => json!([]),
        };
        (
            200,
            json!({"data": {"owner": {"projectV2": {"items": {"nodes": nodes}}}}}),
        )
    })
    .await;
    let mut place = Place::new(None);
    place.base_env.insert("TOKEN".into(), "x".into());
    place.config.env.login_shell = false;
    let (repo, root) = (place.repo.clone(), place.root.clone());
    let fill = |message: &str| {
        place.mcp("TOKEN");
        let role = format!(
            "[tracker]\n{FORGE}project = {{ owner = \"o\", owner_type = \"org\", number = 1 }}\n\
             fields.status = {{ field = \"Status\", values = {STATUS} }}\n\
             fields.priority = {{ scope = \"project\", field = \"Priority\", values = [\"High\"] }}\n"
        );
        place.write(".piton/config.toml", &role);
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        Disk::git(
            &repo,
            &[&who[..], &["commit", "-q", "--allow-empty", "-m", message]].concat(),
        );
    };
    fill("mine");
    let state = std::sync::Mutex::new(crate::state::State::open(&root.join("piton.db")).unwrap());
    let project = |at: &CheckoutPlace| {
        let found = state.lock().unwrap().source_found(at.source_repository().unwrap());
        found.unwrap().project.unwrap()
    };
    let fix = root.join("repo.workers/fix");
    std::fs::create_dir_all(&fix).unwrap();
    Disk::git(&fix, &["init", "-q"]);
    let made = WorkerInfo {
        path: fix.clone(),
        source: repo.clone(),
        label: "fix".into(),
        item_id: Some("github:o/r#1".into()),
        base: Base::Recorded { branch: "main".into() },
    };
    let mine = project(&at(&repo));
    let clone = Repository::at(&fix).unwrap();
    state.lock().unwrap().worker_made(mine, &made, &clone, 1).unwrap();
    // What the priority list has, and the worker that an exact search names.
    let read = async || {
        let trust = |_: &CheckoutPlace| Ok(crate::trust::WorkspaceTrust::nothing());
        let workers = |at: &CheckoutPlace| {
            let project = project(at);
            state.lock().unwrap().project_workers(project).unwrap()
        };
        let context = Context {
            launch_trust: &as_read,
            ..place.context(&trust, &workers, &undecided)
        };
        let Target::Roles(mut roles) = found(&context, &at(&repo)).await else {
            panic!("the tracker is on")
        };
        let connection = match roles.tracker.as_mut().unwrap() {
            Ok(connection) => connection,
            Err(e) => panic!("{e}"),
        };
        connection.client = client(&url, "http://unused");
        let TrackerProvider::GitHub(config) = &connection.tracker else {
            panic!("it's GitHub's")
        };
        let listed = github::list(&connection.client, config, List::Priority, &connection.active).await;
        let found = search_in(*roles, "#1", &mut Timings::default()).await.unwrap();
        let Listing::Ready { items, .. } = found else {
            panic!("{found:?}")
        };
        (
            listed.unwrap().len(),
            items.into_iter().map(|item| item.worker).collect::<Vec<_>>(),
        )
    };
    assert_eq!(read().await, (0, vec![Some(fix.clone())]));
    std::fs::rename(&repo, root.join("away")).unwrap();
    std::fs::create_dir_all(repo.join(".piton")).unwrap();
    Disk::git(&repo, &["init", "-q"]);
    fill("theirs");
    assert_eq!(read().await, (1, vec![None]));
    std::fs::rename(&repo, root.join("theirs")).unwrap();
    std::fs::rename(root.join("away"), &repo).unwrap();
    assert_eq!(read().await, (0, vec![Some(fix)]));
}

/// The program itself is the one the user's own shell finds.
#[tokio::test]
async fn an_agreed_servers_secret_comes_from_the_users_program() {
    let mut place = Place::new(None);
    let (other, mine) = (
        place.find_fnox_in("other/bin", "other"),
        place.find_fnox_in("own/bin", "mine"),
    );
    place.start_daemon_with(other);
    place.profile(&format!("export PATH={mine}\n"));
    assert_eq!(place.own("GHE_TOKEN").await.unwrap(), "mine");
    assert!(!place.root.join("ran-other").exists());
}
