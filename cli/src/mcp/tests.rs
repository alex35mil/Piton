//! `piton mcp`'s requests against a temporary global tier and repository: reads, writes refused and allowed outside a
//! session, and a write in a session over an in-memory connection that answers as the daemon does.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(dir.path()).unwrap();
    let repo = home.join("repo");
    std::fs::create_dir_all(repo.join(".piton")).unwrap();
    std::fs::create_dir_all(home.join(".config/piton")).unwrap();
    std::fs::write(
        repo.join(".piton/config.toml"),
        "# the project's\n[workflows.branches]\nformat = \"identifier-title\"\n[chats.project]\nidle_gap = \"1h\"\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".config/piton/config.toml"),
        "[chats.project]\nidle_gap = \"30m\"\ntimestamps = false\n",
    )
    .unwrap();
    Fixture { _dir: dir, home, repo }
}

fn server(f: &Fixture, writer: Writer) -> Server {
    Server {
        paths: Paths {
            home: f.home.clone(),
            global: f.home.join(".config/piton"),
        },
        view: View::NoSession,
        workspace: f.repo.clone(),
        writer,
    }
}

async fn call(server: &Server, tool: &str, arguments: Value) -> Value {
    let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
    answer(
        server,
        "tools/call",
        &json!({ "name": tool, "arguments": arguments }),
        &out,
    )
    .await
    .unwrap()
}

fn structured(result: &Value) -> &Value {
    &result["structuredContent"]
}

fn is_error(result: &Value) -> bool {
    result["isError"].as_bool().unwrap()
}

#[tokio::test]
async fn initializes_and_lists() {
    let f = fixture();
    let server = server(&f, Writer::Outside);
    let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
    let init = answer(&server, "initialize", &json!({ "protocolVersion": "2025-11-25" }), &out)
        .await
        .unwrap();
    assert_eq!(init["protocolVersion"], protocol::PROTOCOL_VERSION);
    assert_eq!(init["serverInfo"]["name"], "piton");
    let tools = answer(&server, "tools/list", &json!({}), &out).await.unwrap();
    let names: Vec<&str> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["schema", "explain", "get", "check", "set", "search_docs"]);
    let resources = answer(&server, "resources/list", &json!({}), &out).await.unwrap();
    assert!(resources["resources"].as_array().unwrap().len() > 20);
    let read = answer(
        &server,
        "resources/read",
        &json!({ "uri": "piton://docs/daemon/configuration/chats" }),
        &out,
    )
    .await
    .unwrap();
    assert!(
        read["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("[chats.assistant]")
    );
    let missing = answer(&server, "resources/read", &json!({ "uri": "piton://docs/nope" }), &out).await;
    assert_eq!(missing.unwrap_err().code, protocol::RESOURCE_NOT_FOUND);
    let unknown = answer(&server, "nope", &json!({}), &out).await;
    assert_eq!(unknown.unwrap_err().code, protocol::METHOD_NOT_FOUND);
}

/// The schema, a key's subschema with its meaning and placement, where a value comes from, the resolved value, the
/// check, and the docs: all from the configuration module.
#[tokio::test]
async fn reads() {
    let f = fixture();
    let server = server(&f, Writer::Outside);

    let schema = call(&server, "schema", json!({ "key": "workflows.branches.username" })).await;
    assert!(!is_error(&schema));
    let node = &structured(&schema)["schema"];
    assert!(node["description"].as_str().unwrap().contains("prefix"), "{node}");
    assert_eq!(node["x-piton-files"], "users-own");
    let host = call(
        &server,
        "schema",
        json!({ "family": "host", "key": "mcp_server.allow_configuration_changes" }),
    )
    .await;
    assert!(
        structured(&host)["schema"]["description"]
            .as_str()
            .unwrap()
            .contains("outside a session")
    );
    assert!(is_error(&call(&server, "schema", json!({ "key": "nope.x" })).await));

    // A family or a table answers with an outline, a small fraction of the full schema: start there, then drill in.
    let size = |value: &Value| serde_json::to_string(value).unwrap().len();
    let outline = call(&server, "schema", json!({})).await;
    let tables = &structured(&outline)["outline"]["keys"];
    assert_eq!(tables["sandbox"]["type"], "table");
    assert!(
        tables["chats"]["summary"]
            .as_str()
            .unwrap()
            .starts_with("How each kind of chat runs")
    );
    assert_eq!(tables["tracker"]["x-piton-levels"], "project");
    assert!(
        tables["sandbox"]["keys"]["filesystem"]["type"]
            .as_str()
            .unwrap()
            .starts_with("map of")
    );
    let full = call(&server, "schema", json!({ "detail": "full" })).await;
    assert!(structured(&full)["schema"]["properties"]["sandbox"].is_object());
    assert!(
        size(&outline) * 4 < size(&full),
        "outline {} vs full {}",
        size(&outline),
        size(&full)
    );
    // A table's outline goes two levels below it, and says how many keys a deeper table has.
    let chats = call(&server, "schema", json!({ "key": "chats" })).await;
    let app = &structured(&chats)["outline"]["keys"]["assistant"]["keys"];
    assert!(app["idle_gap"]["summary"].as_str().unwrap().contains("gap"));
    assert_eq!(app["memory"]["key_count"], 2);
    assert_eq!(structured(&chats)["key"], "chats");
    // Every family's outline fits a few thousand tokens.
    for family in ["project", "host", "client"] {
        let outline = call(&server, "schema", json!({ "family": family })).await;
        assert!(size(&outline) < 24_000, "{family}: {}", size(&outline));
    }

    let explained = call(&server, "explain", json!({ "key": "chats.project.idle_gap" })).await;
    let explained = structured(&explained);
    let set_in = explained["set_in"].as_array().unwrap();
    assert_eq!(set_in.len(), 2, "{explained}");
    assert_eq!(set_in[0]["level"], "global");
    assert_eq!(set_in[0]["value"], "30m");
    assert_eq!(set_in[1]["level"], "repository");
    assert_eq!(set_in[1]["value"], "1h");
    assert_eq!(explained["effective"], json!({ "state": "value", "value": "1h" }));
    let inherited = call(&server, "explain", json!({ "key": "chats.project.timestamps" })).await;
    assert_eq!(structured(&inherited)["effective"]["value"], false);

    let got = call(&server, "get", json!({ "part": "chats", "key": "project.idle_gap" })).await;
    assert_eq!(structured(&got)["value"], "1h");
    assert!(is_error(&call(&server, "get", json!({ "part": "nope" })).await));

    let checked = call(&server, "check", json!({})).await;
    assert_eq!(structured(&checked)["valid"], true, "{checked}");
    assert!(structured(&checked)["files"].as_array().unwrap().len() >= 2);

    let hits = call(&server, "search_docs", json!({ "query": "repository trust" })).await;
    assert_eq!(
        structured(&hits)["hits"][0]["uri"],
        "piton://docs/daemon/configuration/repository-trust"
    );

    // A broken file is the answer, not a protocol error.
    std::fs::write(f.repo.join(".piton/config.toml"), "[chats.project]\nidle_gap = 5\n").unwrap();
    let broken = call(&server, "get", json!({ "part": "chats" })).await;
    assert!(is_error(&broken));
    assert!(
        structured(&broken)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("idle_gap")
    );
}

/// Outside a session, writes are off unless the host file allows them; with `allow`, only changes that don't decide
/// what an agent may do are written, and the host file never is.
#[tokio::test]
async fn writes_outside_a_session() {
    let f = fixture();
    let server = server(&f, Writer::Outside);
    let before = std::fs::read_to_string(f.repo.join(".piton/config.toml")).unwrap();
    let set = |changes: Value, level: &str| json!({ "changes": changes, "level": level });

    let refused = call(
        &server,
        "set",
        set(json!({ "chats.project.timestamps": true }), "repository"),
    )
    .await;
    assert!(is_error(&refused));
    assert_eq!(structured(&refused)["outcome"], "refused");
    assert!(
        structured(&refused)["reason"]
            .as_str()
            .unwrap()
            .contains("[mcp_server] allow_configuration_changes")
    );
    assert_eq!(
        std::fs::read_to_string(f.repo.join(".piton/config.toml")).unwrap(),
        before
    );

    std::fs::write(
        f.home.join(".config/piton/config.host.toml"),
        "[mcp_server]\nallow_configuration_changes = true\n",
    )
    .unwrap();
    let applied = call(
        &server,
        "set",
        set(json!({ "chats.project.timestamps": true }), "repository"),
    )
    .await;
    assert!(!is_error(&applied), "{applied}");
    assert_eq!(structured(&applied)["outcome"], "applied");
    assert!(
        structured(&applied).get("edited_by_user").is_none(),
        "no one approved it"
    );
    let after = std::fs::read_to_string(f.repo.join(".piton/config.toml")).unwrap();
    assert!(after.starts_with("# the project's\n"), "{after}");
    assert!(after.contains("timestamps = true"), "{after}");
    let unchanged = call(
        &server,
        "set",
        set(json!({ "chats.project.timestamps": true }), "repository"),
    )
    .await;
    assert_eq!(structured(&unchanged)["outcome"], "unchanged");

    // Never what widens the sandbox, runs sessions on the host, or loosens trust, permissions, or workers.
    for (changes, level) in [
        (json!({ "sandbox.profile": "yolo" }), "global"),
        (json!({ "sandbox.filesystem.\"~/.ssh\"": null }), "global"),
        (json!({ "sessions.defaults.runtime": "host" }), "global"),
        (json!({ "trust.reconfirm": "never" }), "global"),
        // Nor what's shared, or a whole table that would take others away with it.
        (json!({ "sync.share_new_items": true }), "global"),
        (json!({ "sync": { "bring_in": "everything" } }), "global"),
        (json!({ "tracker": { "provider": "none" } }), "repository"),
        (json!({ "workflows": { "enabled": true } }), "global"),
        (json!({ "tools.permissions.default_mode": "allow" }), "repository"),
        (json!({ "sessions.permissions.start_session": "allow" }), "repository"),
        (
            json!({ "chats.assistant.timestamps": false, "models.profiles.a.main": "x/y" }),
            "global",
        ),
        (json!({ "daemon.keep_awake": false }), "host"),
        (json!({ "mcp_server.allow_configuration_changes": false }), "host"),
    ] {
        let refused = call(&server, "set", set(changes.clone(), level)).await;
        assert_eq!(structured(&refused)["outcome"], "refused", "{changes}: {refused}");
    }
    assert!(!f.home.join(".config/piton/config.toml").read_link().is_ok());
    let global = std::fs::read_to_string(f.home.join(".config/piton/config.toml")).unwrap();
    assert!(
        !global.contains("yolo") && !global.contains("host") && !global.contains("profiles"),
        "{global}"
    );

    // The client file is the apps' preferences: allowed.
    let client = call(
        &server,
        "set",
        set(json!({ "workspace.session_list.cards": "compact" }), "client"),
    )
    .await;
    assert_eq!(structured(&client)["outcome"], "applied", "{client}");

    // An unknown key or value is refused by the file's readers before anything is written.
    let invalid = call(&server, "set", set(json!({ "chats.project.nope": 1 }), "repository")).await;
    assert!(is_error(&invalid));
}

/// The daemon's end of an in-memory connection: reads one line, holds it for `delay`, answers `outcome`, and returns the
/// line it read.
fn fake_daemon(end: tokio::io::DuplexStream, outcome: Value, delay: Duration) -> tokio::task::JoinHandle<Value> {
    tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(end);
        let mut line = String::new();
        tokio::io::BufReader::new(read).read_line(&mut line).await.unwrap();
        tokio::time::sleep(delay).await;
        write.write_all(format!("{outcome}\n").as_bytes()).await.unwrap();
        serde_json::from_str(&line).unwrap()
    })
}

fn set_call(changes: Value, level: &str) -> write::SetCall {
    write::SetCall::read(&json!({ "changes": changes, "level": level }))
        .ok()
        .unwrap()
}

/// In a session, `set` asks the daemon over the session's channel, naming keys (never text), reports progress while the
/// user decides, and maps the user's answer. The daemon's side (planning, the dialog, the write) is `agent/config.rs`
/// and the view e2e suite.
#[tokio::test(start_paused = true)]
async fn writes_in_a_session() {
    let (ours, theirs) = tokio::io::duplex(4096);
    let daemon = fake_daemon(
        theirs,
        json!({ "outcome": "approved", "path": "/r/.piton/config.toml", "edited_by_user": true }),
        Duration::from_secs(40),
    );
    let ticks = std::sync::atomic::AtomicU32::new(0);
    let progress = || {
        ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    };
    let applied = write::over(
        ours,
        "t",
        set_call(json!({ "sandbox.profile": "yolo" }), "repository"),
        progress,
    )
    .await;
    assert!(!applied.is_error, "{}", applied.value);
    assert_eq!(applied.value["outcome"], "approved");
    assert_eq!(applied.value["edited_by_user"], true);
    let sent = daemon.await.unwrap();
    assert_eq!(sent["token"], "t");
    assert_eq!(
        sent["request"],
        json!({ "type": "config_set", "level": "repository", "local": false, "changes": { "sandbox.profile": "yolo" } })
    );
    // Every 15 s while the user decides, so the client's 60 s timeout doesn't drop the call.
    assert_eq!(ticks.load(std::sync::atomic::Ordering::Relaxed), 2);

    let (ours, theirs) = tokio::io::duplex(4096);
    let daemon = fake_daemon(
        theirs,
        json!({ "outcome": "rejected", "path": "/r", "notes": [{ "note": "no" }] }),
        Duration::ZERO,
    );
    let rejected = write::over(
        ours,
        "t",
        set_call(json!({ "chats.assistant.timestamps": false }), "global"),
        || {},
    )
    .await;
    daemon.await.unwrap();
    assert!(rejected.is_error);
    assert_eq!(rejected.value["outcome"], "rejected");
    assert_eq!(rejected.value["notes"][0]["note"], "no");

    let (ours, theirs) = tokio::io::duplex(4096);
    let daemon = fake_daemon(
        theirs,
        json!({ "type": "refused", "why": "not_allowed", "message": "no" }),
        Duration::ZERO,
    );
    let refused = write::over(
        ours,
        "t",
        set_call(json!({ "chats.assistant.timestamps": false }), "global"),
        || {},
    )
    .await;
    daemon.await.unwrap();
    assert!(refused.is_error);
    assert_eq!(refused.value["error"]["kind"], "refused");
}

/// In a session, a repository change goes to the session's own project only: naming another project is refused before
/// the daemon is asked, so the user is never shown a diff of a file the call didn't name.
#[tokio::test]
async fn a_session_changes_only_its_project() {
    let f = fixture();
    let other = f.home.join("other");
    std::fs::create_dir_all(other.join(".piton")).unwrap();
    let mut server = server(
        &f,
        Writer::Session {
            socket: f.home.join("missing.sock"),
            token: "t".into(),
        },
    );
    server.view = View::Session(Box::new(crate::agent::facts::Facts {
        runtime: crate::config::SessionRuntime::Sandbox,
        reviewers: Default::default(),
        gates: Default::default(),
        grants: crate::config::GrantFilter::All.into(),
        protected: crate::agent::Protected::new(&crate::agent::ProtectedFacts {
            source: &f.repo,
            checkout: &f.repo,
            levels: &[],
            agent_dirs: &[],
            fnox_files: &[],
            global: &f.home.join(".config/piton"),
            home: &f.home,
            excluded: &[],
        }),
        global: f.home.join(".config/piton"),
        local_config: None,
        workspace: crate::agent::facts::FactWorkspace {
            path: f.repo.clone(),
            checkout: f.repo.clone(),
            relation: crate::agent::facts::FactRelation::Source,
        },
        owner: crate::agent::facts::FactOwner::Standalone,
    }));
    let elsewhere = call(
        &server,
        "set",
        json!({ "changes": { "chats.project.timestamps": false }, "level": "repository", "workspace": other }),
    )
    .await;
    assert_eq!(structured(&elsewhere)["outcome"], "refused", "{elsewhere}");
    assert!(
        structured(&elsewhere)["reason"]
            .as_str()
            .unwrap()
            .contains("isn't this session's project")
    );
    // Its own project (named, or by default) goes to the daemon: here unreachable, so the call got that far.
    for arguments in [
        json!({ "changes": { "chats.project.timestamps": false }, "level": "repository", "workspace": f.repo }),
        json!({ "changes": { "chats.project.timestamps": false }, "level": "repository" }),
    ] {
        let own = call(&server, "set", arguments).await;
        assert_eq!(structured(&own)["error"]["kind"], "unreachable", "{own}");
    }
}

/// In a session, the progress a waiting `set` reports reaches the client as `notifications/progress` for its token, and
/// a call whose session can't be reached is an error the caller sees.
#[tokio::test]
async fn session_progress_and_unreachable() {
    let f = fixture();
    let writer = Writer::Session {
        socket: f.home.join("missing.sock"),
        token: "t".into(),
    };
    let server = server(&f, writer);
    let unreachable = call(
        &server,
        "set",
        json!({ "changes": { "chats.assistant.timestamps": false }, "level": "global" }),
    )
    .await;
    assert!(is_error(&unreachable));
    assert_eq!(structured(&unreachable)["error"]["kind"], "unreachable");
    assert_eq!(
        protocol::progress(&json!(7), 1, "waiting")["params"],
        json!({ "progressToken": 7, "progress": 1, "message": "waiting" })
    );
    assert_eq!(
        protocol::progress_token(&json!({ "_meta": { "progressToken": "a" } })),
        Some(json!("a"))
    );
}

/// Arguments that can't be used are protocol errors: a bad key never reaches the daemon or a file.
#[tokio::test]
async fn bad_arguments() {
    let f = fixture();
    let server = server(&f, Writer::Outside);
    let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
    for (tool, arguments) in [
        ("set", json!({ "changes": {}, "level": "global" })),
        ("set", json!({ "changes": { "a..b": 1 }, "level": "global" })),
        ("set", json!({ "changes": { "a": 1 }, "level": "elsewhere" })),
        ("explain", json!({})),
        ("schema", json!({ "family": "nope" })),
        ("schema", json!({ "detail": "some" })),
        ("nope", json!({})),
    ] {
        let error = answer(
            &server,
            "tools/call",
            &json!({ "name": tool, "arguments": arguments }),
            &out,
        )
        .await;
        assert_eq!(error.unwrap_err().code, protocol::INVALID_PARAMS, "{tool} {arguments}");
    }
}
