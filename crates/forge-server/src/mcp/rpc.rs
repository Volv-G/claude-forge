//! The JSON-RPC layer shared by the three MCP endpoints (Prime's `/mcp/{project}`, the
//! per-execution `/mcp-human` and the overseer's `/mcp/overseer`): parsing, `initialize`,
//! `ping`, `tools/list`, `tools/call`, notifications, errors and batches. What differs
//! per endpoint (who may call, which tools, how a result is rendered, how a one-element
//! batch is answered) is the [`ToolHost`] and the [`BatchMode`].

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::future::Future;

/// A tool's result: text for the model, and whether it is an error.
pub(crate) type ToolOut = Result<Value, String>;

pub(crate) const PROTOCOL_FALLBACK: &str = "2025-06-18";

/// A successful result made of MCP content blocks (text and images) rather than one text:
/// `{CONTENT_KEY: [blocks]}`, built by [`content_result`]. `tools/call` returns the blocks as they are.
const CONTENT_KEY: &str = "__mcp_content";

/// A tool result with content blocks besides text, e.g. the images of a human answer
/// (`{"type": "image", "data": <base64>, "mimeType": ...}`).
pub(crate) fn content_result(blocks: Vec<Value>) -> Value {
    json!({ CONTENT_KEY: blocks })
}

/// An image (PNG) plus a text that stands on its own (runtimes without images still get it): the
/// screenshot tool's result.
pub(crate) fn with_image(png: &[u8], text: &str) -> Value {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    content_result(vec![json!({"type": "image", "data": data, "mimeType": "image/png"}), json!({"type": "text", "text": text})])
}

/// How a batch (JSON array) is answered. The endpoints differ today and keep doing so.
#[derive(Clone, Copy)]
pub(crate) enum BatchMode {
    /// A batch is always answered with an array (of the non-empty answers).
    Array,
    /// A one-element batch is answered with the single object; other batches with an array.
    Unwrap,
}

/// What an endpoint offers: its identity, its tools and how it runs them.
pub(crate) trait ToolHost: Sync {
    fn server_name(&self) -> &'static str;
    fn instructions(&self) -> &'static str;
    fn tools(&self) -> Vec<Value>;
    fn call(&self, name: &str, args: &Value) -> impl Future<Output = ToolOut> + Send;
    /// The text of a successful result that is not a string.
    fn render(&self, v: &Value) -> String {
        serde_json::to_string_pretty(v).unwrap_or_default()
    }
}

/// The MCP endpoints are only for the local machine: refuse requests that came through a proxy.
pub(crate) fn refuse_proxied(headers: &HeaderMap) -> Option<Response> {
    if crate::auth::came_through_proxy(headers) {
        return Some((StatusCode::FORBIDDEN, "the MCP endpoint is only available locally").into_response());
    }
    None
}

pub(crate) fn rpc_json(v: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

/// Answer one request body (a message or a batch) for `host`.
pub(crate) async fn serve<H: ToolHost>(host: &H, body: &[u8], mode: BatchMode) -> Response {
    let msg: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return rpc_json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
    };
    match (mode, msg) {
        (BatchMode::Array, Value::Array(items)) => {
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = handle(host, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_json(Value::Array(out))
            }
        }
        (BatchMode::Array, m) => match handle(host, m).await {
            Some(r) => rpc_json(r),
            None => StatusCode::ACCEPTED.into_response(),
        },
        (BatchMode::Unwrap, msg) => {
            let items = match msg {
                Value::Array(items) => items,
                m => vec![m],
            };
            let batch = items.len() != 1;
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = handle(host, m).await {
                    out.push(r);
                }
            }
            match (out.len(), batch) {
                (0, _) => StatusCode::ACCEPTED.into_response(),
                (1, false) => rpc_json(out.remove(0)),
                _ => rpc_json(Value::Array(out)),
            }
        }
    }
}

async fn handle<H: ToolHost>(host: &H, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let id = id?; // notifications get no response
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_FALLBACK),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": host.server_name(), "version": env!("CARGO_PKG_VERSION")},
            "instructions": host.instructions(),
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": host.tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (name, args) = super::aliases::canonical(name, &args);
            let (text, is_error) = match host.call(&name, &args).await {
                Ok(Value::Object(mut m)) if m.get(CONTENT_KEY).is_some_and(Value::is_array) => {
                    let blocks = m.remove(CONTENT_KEY).unwrap_or_default();
                    return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"content": blocks, "isError": false}}));
                }
                Ok(Value::String(s)) => (s, false),
                Ok(v) => (host.render(&v), false),
                Err(e) => (e, true),
            };
            Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}
