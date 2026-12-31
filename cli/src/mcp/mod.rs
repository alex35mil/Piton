//! `piton mcp`: an MCP server on stdin and stdout for any MCP client (the Assistant, an editor, the user's own tools).
//! It exposes Piton's configuration (its schema, where each value comes from, the resolved values, a check, and
//! changes) and Piton's user documentation. An entry point like `commands`: every answer comes from `crate::config`
//! and the embedded docs; it holds no model of its own.
//!
//! - [`protocol`]: JSON-RPC and MCP messages.
//! - [`tools`]: the read tools and their descriptions.
//! - [`write`]: `set`, through the session's channel or, outside one, as the host file allows.
//! - [`docs`]: the documentation, as resources and search.
//!
//! Each request is answered on its own task, so a `set` waiting for the user's approval never holds up another call;
//! `notifications/cancelled` or the end of stdin drops it, which closes the approval dialog.

pub mod docs;
pub mod protocol;
pub mod tools;
pub mod write;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use self::{
    protocol::{ErrorObject, Message},
    tools::Answer,
    write::Writer,
};
use crate::{
    agent::facts::{Context, View},
    config::{Paths, Resolved},
    project::Workspace,
};

/// How often a waiting `set` reports progress, which resets the client's request timeout (pi's is 60 seconds).
pub const PROGRESS_EVERY: Duration = Duration::from_secs(15);

/// What every request reads: the configuration's paths and view, the default workspace, and where writes go.
pub struct Server {
    pub paths: Paths,
    pub view: View,
    /// The folder tools read when a call names none.
    pub workspace: PathBuf,
    pub writer: Writer,
}

impl Server {
    /// The server for this process: inside a Piton session, the session's view (its global tier, kept grants, and
    /// runtime) and channel; outside one, this process's.
    pub fn current(workspace: Option<&Path>, config_home: Option<&Path>) -> Result<Self, String> {
        let context = Context::current();
        let view = View::of(&context).map_err(|e| e.to_string())?;
        let writer = match context {
            Context::Session { socket, token } => Writer::Session { socket, token },
            Context::NoSession => Writer::Outside,
        };
        let workspace = workspace
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Self {
            paths: view.paths(config_home),
            view,
            workspace,
            writer,
        })
    }

    /// The workspace a call names (relative to the server's), or the server's.
    pub fn workspace(&self, folder: Option<&str>) -> Result<Workspace, Answer> {
        let path = tools::folder(&self.workspace, &self.paths.home, folder);
        crate::launch::resolve_workspace(&path).map_err(|e| Answer::error("workspace", e.to_string()))
    }

    /// The session's source checkout, in a session.
    pub fn session_source(&self) -> Option<PathBuf> {
        match &self.view {
            View::Session(facts) => Some(match &facts.workspace.relation {
                crate::agent::facts::FactRelation::Source => facts.workspace.checkout.clone(),
                crate::agent::facts::FactRelation::Worker { source, .. } => source.clone(),
            }),
            View::NoSession => None,
        }
    }

    /// The session's view as the daemon has it now: this server lives as long as the session, which may keep less by then.
    fn view_now(&self) -> Result<View, Answer> {
        match &self.writer {
            Writer::Session { socket, token } => View::of(&Context::Session {
                socket: socket.clone(),
                token: token.clone(),
            })
            .map_err(|e| Answer::error("session", e.to_string())),
            Writer::Outside => Ok(self.view.clone()),
        }
    }

    /// The workspace's resolved configuration, its committed grants kept as the session or the user's trust decided.
    pub fn resolve(&self, workspace: &Workspace) -> Result<Resolved, Answer> {
        let view = self.view_now()?;
        let filter = crate::trust::workspace_filter(&view, workspace, &self.paths);
        crate::config::resolve(workspace, &self.paths, view.runtime(), &filter)
            .map_err(|e| Answer::error("invalid", e.to_string()))
    }
}

/// Serves stdin and stdout until stdin closes.
pub async fn serve(server: Server) {
    let server = Arc::new(server);
    let (out, mut lines_out) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = lines_out.recv().await {
            let mut text = line.to_string();
            text.push('\n');
            if stdout.write_all(text.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let mut running: HashMap<String, tokio::task::AbortHandle> = HashMap::new();
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        running.retain(|_, task| !task.is_finished());
        match Message::parse(&line) {
            Err(error) => {
                let _ = out.send(protocol::unattributed_error(&error));
            }
            Ok(None) => {}
            Ok(Some(Message::Notification { method, params })) => {
                if method == "notifications/cancelled"
                    && let Some(id) = params.get("requestId")
                    && let Some(task) = running.remove(&id.to_string())
                {
                    // Dropping the call closes its channel connection: the daemon closes the dialog.
                    task.abort();
                }
            }
            Ok(Some(Message::Request { id, method, params })) => {
                let server = server.clone();
                let out = out.clone();
                let key = id.to_string();
                let task = tokio::spawn(async move {
                    let line = match answer(&server, &method, &params, &out).await {
                        Ok(result) => protocol::response(&id, result),
                        Err(error) => protocol::error_response(&id, &error),
                    };
                    let _ = out.send(line);
                });
                running.insert(key, task.abort_handle());
            }
        }
    }
    // stdin closed: the client is gone; a pending approval is withdrawn.
    for task in running.into_values() {
        task.abort();
    }
    drop(out);
    let _ = writer.await;
}

/// One request's result.
async fn answer(
    server: &Server,
    method: &str,
    params: &Value,
    out: &tokio::sync::mpsc::UnboundedSender<Value>,
) -> Result<Value, ErrorObject> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": protocol::PROTOCOL_VERSION,
            "capabilities": { "tools": {}, "resources": {} },
            "serverInfo": { "name": "piton", "title": "Piton", "version": crate::VERSION },
            "instructions": "Piton's configuration and documentation. Use `schema` for what a key means and where it may be set, `explain` for where a value comes from, `get` and `check` for the resolved configuration, and `search_docs` or the piton://docs/ resources for how Piton works. `set` changes keys: in a Piton session the user approves the diff.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools::list()),
        "resources/list" => Ok(json!({ "resources": docs::resources() })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "resources/read" => {
            let uri = params
                .get("uri")
                .and_then(Value::as_str)
                .ok_or_else(|| ErrorObject::invalid_params("`uri` is required"))?;
            let resource = docs::read(uri).ok_or_else(|| ErrorObject {
                code: protocol::RESOURCE_NOT_FOUND,
                message: format!("no resource {uri}"),
            })?;
            Ok(json!({ "contents": [{ "uri": resource.uri, "mimeType": resource.mime_type, "text": resource.text }] }))
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| ErrorObject::invalid_params("`name` is required"))?;
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let bad = |tools::BadArguments(message)| ErrorObject::invalid_params(message);
            let answer = match name {
                "set" => {
                    let call = write::SetCall::read(&arguments).map_err(bad)?;
                    let token = protocol::progress_token(params);
                    let count = std::sync::atomic::AtomicU64::new(0);
                    let progress = || {
                        if let Some(token) = &token {
                            let n = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                            let _ = out.send(protocol::progress(token, n, "waiting for the user's approval"));
                        }
                    };
                    write::set(server, call, progress).await
                }
                // Reads a few small files: answered inline.
                name => tools::call(server, name, &arguments)
                    .map_err(bad)?
                    .ok_or_else(|| ErrorObject::invalid_params(format!("unknown tool {name:?}")))?,
            };
            Ok(protocol::tool_result(&answer.value, answer.is_error))
        }
        _ => Err(ErrorObject {
            code: protocol::METHOD_NOT_FOUND,
            message: format!("unknown method {method:?}"),
        }),
    }
}

/// `piton mcp`'s own runtime: a small one, since it serves one client.
pub fn run(workspace: Option<&Path>, config_home: Option<&Path>) -> Result<(), String> {
    let server = Server::current(workspace, config_home)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(serve(server));
    Ok(())
}

#[cfg(test)]
mod tests;
