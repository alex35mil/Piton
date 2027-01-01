//! `piton mcp`'s `set`: in a Piton session, through the session's channel (`config_set`), so the daemon plans the
//! change and the user approves its diff; outside one, only when the host file allows it (`[mcp_server] allow_configuration_changes = true`),
//! and then only changes that don't decide what an agent may do (`WriteLevel::reach`). An outside tool never widens a
//! sandbox.

use serde_json::{Value, json};

use super::{
    Server,
    tools::{Answer, BadArguments},
};
use crate::{
    agent::config::{ConfigLevel, ConfigSetOutcome},
    config::{ChangeReach, ConfigFile, KeyChange, Sharing, WriteLevel},
};

/// Where the server runs, for writes.
#[derive(Debug, Clone)]
pub enum Writer {
    /// In a Piton session: the session's channel.
    Session { socket: std::path::PathBuf, token: String },
    /// Outside any session.
    Outside,
}

/// A `set` call, read from its arguments.
pub struct SetCall {
    level: ConfigLevel,
    local: bool,
    changes: serde_json::Map<String, Value>,
    workspace: Option<String>,
}

impl SetCall {
    pub fn read(arguments: &Value) -> Result<Self, BadArguments> {
        let changes = match arguments.get("changes") {
            Some(Value::Object(map)) if !map.is_empty() => map.clone(),
            Some(Value::Object(_)) => return Err(BadArguments("`changes` is empty".into())),
            _ => {
                return Err(BadArguments(
                    "`changes` must be an object of dotted keys to values".into(),
                ));
            }
        };
        let level: ConfigLevel = serde_json::from_value(arguments.get("level").cloned().unwrap_or_default())
            .map_err(|_| BadArguments("`level` must be global, repository, host, or client".into()))?;
        let local = match arguments.get("local") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(local)) => *local,
            Some(_) => return Err(BadArguments("`local` must be a boolean".into())),
        };
        let workspace = match arguments.get("workspace") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(BadArguments("`workspace` must be a string".into())),
        };
        // Keys are checked now, so a typo is a protocol error before anyone is asked.
        KeyChange::from_changes(changes.clone()).map_err(BadArguments)?;
        Ok(Self {
            level,
            local,
            changes,
            workspace,
        })
    }
}

/// Runs a `set` call. In a session it waits for the user; `progress` is called while it waits.
pub async fn set(server: &Server, call: SetCall, progress: impl Fn()) -> Answer {
    match &server.writer {
        Writer::Session { socket, token } => match session_project(server, &call) {
            Ok(()) => in_session(socket, token, call, progress).await,
            Err(answer) => answer,
        },
        Writer::Outside => outside(server, call),
    }
}

/// In a session, a repository change goes to the session's own project (the daemon plans it from the session's source):
/// a call naming another project is refused rather than quietly changing this one.
fn session_project(server: &Server, call: &SetCall) -> Result<(), Answer> {
    match (call.level, &call.workspace) {
        (ConfigLevel::Repository, Some(folder)) => {
            let named = server.workspace(Some(folder))?;
            match server.session_source() {
                Some(source) if source == named.source() => Ok(()),
                Some(source) => Err(refused(&format!(
                    "{} isn't this session's project ({}): a session changes only its own project's files",
                    named.source().display(),
                    source.display()
                ))),
                None => Ok(()),
            }
        }
        (ConfigLevel::Repository, None) | (ConfigLevel::Global | ConfigLevel::Host | ConfigLevel::Client, _) => Ok(()),
    }
}

async fn in_session(socket: &std::path::Path, token: &str, call: SetCall, progress: impl Fn()) -> Answer {
    match tokio::net::UnixStream::connect(socket).await {
        Ok(stream) => over(stream, token, call, progress).await,
        Err(e) => Answer::error(
            "unreachable",
            format!("can't reach piton's daemon at {}: {e}", socket.display()),
        ),
    }
}

/// `config_set` over a connection to the agent socket: one line out, one line back, progress while it waits.
pub async fn over<S>(stream: S, token: &str, call: SetCall, progress: impl Fn()) -> Answer
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let request = json!({
        "type": "config_set",
        "level": call.level,
        "local": call.local,
        "changes": call.changes,
    });
    let line = json!({ "token": token, "request": request }).to_string();
    let exchange = async {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let mut stream = tokio::io::BufReader::new(stream);
        stream.get_mut().write_all(format!("{line}\n").as_bytes()).await?;
        let mut answer = String::new();
        stream.read_line(&mut answer).await?;
        Ok::<String, std::io::Error>(answer)
    };
    tokio::pin!(exchange);
    let mut tick = tokio::time::interval(super::PROGRESS_EVERY);
    tick.tick().await;
    let answer = loop {
        tokio::select! {
            answer = &mut exchange => break answer,
            _ = tick.tick() => progress(),
        }
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(e) => return Answer::error("unreachable", format!("piton's daemon closed the connection: {e}")),
    };
    let value: Value = match serde_json::from_str(&answer) {
        Ok(value) => value,
        Err(_) => return Answer::error("unreadable", format!("piton's daemon sent {:?}", answer.trim())),
    };
    if value.get("type").and_then(Value::as_str) == Some("refused") {
        let message = value.get("message").and_then(Value::as_str).unwrap_or_default();
        return Answer::error("refused", format!("piton's daemon refused: {message}"));
    }
    match serde_json::from_value::<ConfigSetOutcome>(value.clone()) {
        Ok(
            outcome @ (ConfigSetOutcome::Approved { .. }
            | ConfigSetOutcome::Applied { .. }
            | ConfigSetOutcome::Unchanged { .. }),
        ) => Answer {
            value: serde_json::to_value(outcome).unwrap_or_default(),
            is_error: false,
        },
        Ok(
            outcome @ (ConfigSetOutcome::Rejected { .. } | ConfigSetOutcome::Refused { .. } | ConfigSetOutcome::Ended),
        ) => Answer {
            value: serde_json::to_value(outcome).unwrap_or_default(),
            is_error: true,
        },
        Err(_) => Answer::error("unreadable", format!("piton's daemon sent {value}")),
    }
}

/// Outside a session: the host file decides, and only agent-neutral keys are written.
fn outside(server: &Server, call: SetCall) -> Answer {
    let allowed = crate::config::host(&server.paths)
        .ok()
        .and_then(|host| host.mcp_server.allow_configuration_changes)
        .unwrap_or(false);
    if !allowed {
        return refused(
            "writes are off outside a Piton session: set `[mcp_server] allow_configuration_changes = true` in config.host.toml to allow \
                 changes that don't decide what an agent may do, or make this change in a Piton session, where you \
                 approve it",
        );
    }
    let level = match call.level {
        ConfigLevel::Global => WriteLevel::Global,
        ConfigLevel::Host => WriteLevel::Host,
        ConfigLevel::Client => WriteLevel::Client,
        ConfigLevel::Repository => {
            let workspace = match server.workspace(call.workspace.as_deref()) {
                Ok(workspace) => workspace,
                Err(answer) => return answer,
            };
            crate::trust::repository_level(&server.view, workspace.source(), &server.paths)
        }
    };
    let changes = match KeyChange::from_changes(call.changes) {
        Ok(changes) => changes,
        Err(e) => return Answer::error("invalid", e),
    };
    match level.reach(&changes) {
        ChangeReach::Neutral => {}
        ChangeReach::Agent { keys } => {
            return refused(&format!(
                "{} decide what an agent may do or how the daemon runs: change them in a Piton session, where you \
                 approve the diff, or edit the file yourself",
                keys.join(", ")
            ));
        }
    }
    let sharing = match call.local {
        true => Sharing::Local,
        false => Sharing::Shared,
    };
    let file = ConfigFile { level, sharing };
    let plan = match file.plan(&server.paths, &changes) {
        Ok(plan) => plan,
        Err(e) => return Answer::error("invalid", e.to_string()),
    };
    if plan.content.is_none() {
        return Answer {
            value: serde_json::to_value(ConfigSetOutcome::Unchanged { path: plan.path }).unwrap_or_default(),
            is_error: false,
        };
    }
    match file.write(&server.paths, &changes) {
        Ok(added) => Answer {
            value: serde_json::to_value(ConfigSetOutcome::Applied {
                path: plan.path,
                added: added.map(|added| added.to_string()),
            })
            .unwrap_or_default(),
            is_error: false,
        },
        Err(e) => Answer::error("invalid", e.to_string()),
    }
}

fn refused(reason: &str) -> Answer {
    Answer {
        value: serde_json::to_value(ConfigSetOutcome::Refused {
            reason: reason.to_string(),
        })
        .unwrap_or_default(),
        is_error: true,
    }
}
