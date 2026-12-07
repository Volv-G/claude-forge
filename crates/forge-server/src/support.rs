//! Helpers shared by the HTTP handlers and the MCP endpoints: bearer tokens,
//! workspace paths, chat image refs, tool arguments and the tool-definition builder.

use crate::auth::Principal;
use crate::{err, ApiResult, AppState};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::PathBuf;
use tokio::sync::broadcast::error::RecvError;

/// The bearer token of a request (empty when there is none).
pub(crate) fn bearer_token(headers: &HeaderMap) -> &str {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("")
}

/// A path without the `\\?\` prefix `canonicalize` adds on Windows.
pub(crate) fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => p,
    }
}

/// An image uploaded to a chat, as a message refers to it.
#[derive(Deserialize)]
pub(crate) struct ChatImageRef {
    pub(crate) label: String,
    pub(crate) file: String,
}

/// Validate the image refs of a chat message (400 for a bad file name).
pub(crate) fn chat_images(refs: Vec<ChatImageRef>) -> ApiResult<Vec<forge_engine::ChatImage>> {
    let mut images = Vec::new();
    for i in refs {
        let media = forge_engine::chat::valid_image_file(&i.file).ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("invalid image file `{}`", i.file)))?;
        images.push(forge_engine::ChatImage { label: i.label, file: i.file, media_type: media.to_string() });
    }
    Ok(images)
}

/// A file attached to a chat message or an answer, as the client refers to it (the rest comes
/// from the attachment store).
#[derive(Deserialize)]
pub(crate) struct ChatFileRef {
    pub(crate) label: String,
    pub(crate) id: String,
}

/// The file refs of a message or answer; the engine checks them against the attachment store.
pub(crate) fn chat_files(refs: Vec<ChatFileRef>) -> Vec<forge_engine::attachments::ChatFile> {
    refs.into_iter().map(|f| forge_engine::attachments::ChatFile { label: f.label, id: f.id, name: String::new(), size: 0, media_type: String::new() }).collect()
}

/// A required, non-blank string argument of a tool call.
pub(crate) fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("missing `{k}`"))
}

/// An optional, non-blank string argument of a tool call.
pub(crate) fn opt_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

/// An optional array of strings (missing or null: empty).
pub(crate) fn str_list(a: &Value, k: &str) -> Result<Vec<String>, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => v
            .as_array()
            .ok_or_else(|| format!("`{k}` must be an array of strings"))?
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("`{k}` must all be strings")))
            .collect(),
    }
}

/// An array of strings, or an error (no silent dropping of bad items).
pub(crate) fn strict_string_list(v: &Value) -> Result<Vec<String>, String> {
    let arr = v.as_array().ok_or("labels must be an array of strings ([] clears them)")?;
    arr.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("labels must all be strings, got {x}"))).collect()
}

/// An MCP tool definition.
pub(crate) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

/// The role a handler needs on top of the path guard.
pub(crate) enum Need {
    /// The configured prime role (`ServerOptions::prime_role`).
    Prime,
}

/// Refuse (403) a principal below the needed role. `what` names the subject and
/// verb of the message: "<what> the <role> role".
pub(crate) fn require(s: &AppState, p: &Principal, need: Need, what: &str) -> ApiResult<()> {
    let min = match need {
        Need::Prime => s.opts.prime_role,
    };
    if p.role < min {
        return Err(err(StatusCode::FORBIDDEN, format!("{what} the {min} role")));
    }
    Ok(())
}

/// An SSE stream that starts with a snapshot and then forwards the events of `rx` as
/// `event` messages. When the receiver lags, `resync` makes a fresh snapshot and receiver (the
/// stream ends if it returns `None`); when the sender is gone the stream ends.
pub(crate) fn snapshot_stream<T, R>(first: Event, rx: tokio::sync::broadcast::Receiver<T>, resync: R) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    T: serde::Serialize + Clone + Send + 'static,
    R: Fn() -> Option<(Event, tokio::sync::broadcast::Receiver<T>)> + Send + 'static,
{
    let state = (rx, Some(first), resync);
    let stream = futures::stream::unfold(state, |(mut rx, mut pending, resync)| async move {
        if let Some(ev) = pending.take() {
            return Some((Ok(ev), (rx, pending, resync)));
        }
        match rx.recv().await {
            Ok(ev) => {
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Some((Ok(Event::default().event("event").data(data)), (rx, pending, resync)))
            }
            Err(RecvError::Lagged(_)) => {
                let (snapshot, new_rx) = resync()?;
                Some((Ok(snapshot), (new_rx, pending, resync)))
            }
            Err(RecvError::Closed) => None,
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// An error of an MCP tool call: converts to the error string of the RPC reply at the boundary
/// (`ToolOut` is `Result<Value, String>`), from the engine's typed errors and from `anyhow`.
pub(crate) struct ToolErr(String);

impl From<ToolErr> for String {
    fn from(e: ToolErr) -> String {
        e.0
    }
}

impl From<forge_engine::ProjectError> for ToolErr {
    fn from(e: forge_engine::ProjectError) -> Self {
        ToolErr(e.message().to_string())
    }
}

impl From<forge_engine::PageError> for ToolErr {
    fn from(e: forge_engine::PageError) -> Self {
        ToolErr(e.message().to_string())
    }
}

impl From<forge_engine::ChatError> for ToolErr {
    fn from(e: forge_engine::ChatError) -> Self {
        ToolErr(e.message().to_string())
    }
}

impl From<anyhow::Error> for ToolErr {
    fn from(e: anyhow::Error) -> Self {
        ToolErr(format!("{e:#}"))
    }
}
