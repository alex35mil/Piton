//! MCP's JSON-RPC messages, as `piton mcp` reads and writes them: one JSON object per line on stdin and stdout (the
//! stdio transport), protocol revision `2025-11-25`. Only what the server uses: requests, notifications, responses,
//! and error responses.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol revision this server speaks. A client asking for another gets this one back, as the spec says, and
/// decides whether to go on.
pub const PROTOCOL_VERSION: &str = "2025-11-25";

/// A request's id: a number or a string, echoed back as received.
pub type RequestId = Value;

/// One line from the client.
#[derive(Debug, Clone, Deserialize)]
pub struct Incoming {
    #[serde(default)]
    pub id: Option<RequestId>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// What the client sent: a request (it has an id and waits for the answer) or a notification.
#[derive(Debug, Clone)]
pub enum Message {
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

impl Message {
    /// A line read from the client; `Err` with the JSON-RPC error to answer when it isn't a message this server reads.
    /// A response from the client (to a request this server never sends) is ignored: `Ok(None)`.
    pub fn parse(line: &str) -> Result<Option<Message>, ErrorObject> {
        let value: Value = serde_json::from_str(line).map_err(|e| ErrorObject {
            code: PARSE_ERROR,
            message: format!("not JSON: {e}"),
        })?;
        if value.get("method").is_none() && (value.get("result").is_some() || value.get("error").is_some()) {
            return Ok(None);
        }
        let incoming: Incoming = serde_json::from_value(value).map_err(|e| ErrorObject {
            code: INVALID_REQUEST,
            message: e.to_string(),
        })?;
        let params = incoming.params.unwrap_or(Value::Object(Default::default()));
        Ok(Some(match incoming.id {
            Some(id) => Message::Request {
                id,
                method: incoming.method,
                params,
            },
            None => Message::Notification {
                method: incoming.method,
                params,
            },
        }))
    }
}

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
/// MCP's code for a resource that doesn't exist.
pub const RESOURCE_NOT_FOUND: i64 = -32002;

/// A JSON-RPC error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorObject {
    pub code: i64,
    pub message: String,
}

impl ErrorObject {
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: INVALID_PARAMS,
            message: message.into(),
        }
    }
}

/// A line to the client.
pub fn response(id: &RequestId, result: Value) -> Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error_response(id: &RequestId, error: &ErrorObject) -> Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

/// An error that names no request (a line that couldn't be read).
pub fn unattributed_error(error: &ErrorObject) -> Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": Value::Null, "error": error })
}

/// `notifications/progress` for a request that carried a `progressToken`.
pub fn progress(token: &Value, progress: u64, message: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": { "progressToken": token, "progress": progress, "message": message },
    })
}

/// A request's `_meta.progressToken`, when it has one.
pub fn progress_token(params: &Value) -> Option<Value> {
    params.get("_meta").and_then(|meta| meta.get("progressToken")).cloned()
}

/// A tool's result: its JSON as text (for clients that read only text) and as `structuredContent`.
pub fn tool_result(value: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    serde_json::json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": value,
        "isError": is_error,
    })
}
