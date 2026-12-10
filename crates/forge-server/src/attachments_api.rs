//! File attachments of chat messages and answers (docs/design/file-attachments.md):
//! `/api/projects/{id}/attachments…` and `/api/overseer/attachments…`. Every route needs the
//! Prime role (documents may be personal) and none is reachable from a shared page (`/p/…`).
//! Handlers log ids, sizes and refusal reasons, never contents or original names.

use crate::auth::Principal;
use crate::error::not_found;
use crate::support::{require, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use axum::{Extension, Json};
use forge_engine::attachments::{Attachment, AttachmentError, AttachmentSettings, FileKind, OVERSEER_SCOPE};
use serde::Deserialize;
use serde_json::{json, Value};

/// Uploads are capped a little above the largest per-file limit a project can set, so the
/// handler can give a clear error.
pub(crate) const MAX_ATTACHMENT_UPLOAD: usize = forge_engine::types::attachments::MAX_FILE_MB_CEILING as usize * 1024 * 1024 + 64 * 1024;

/// A project's scope and limits (404 for an unknown project).
fn project_scope(s: &AppState, p: &Principal, id: &str) -> ApiResult<(String, AttachmentSettings, bool)> {
    require(s, p, Need::Prime, "attachments require")?;
    let project = s.engine.projects().get(id).ok_or_else(|| not_found(id))?;
    Ok((project.id.clone(), project.attachments.clone(), project.archived_at.is_some()))
}

fn overseer_scope(s: &AppState, p: &Principal) -> ApiResult<(String, AttachmentSettings, bool)> {
    require(s, p, Need::Prime, "the overseer requires")?;
    Ok((OVERSEER_SCOPE.to_string(), AttachmentSettings::default(), false))
}

/// The HTTP error of an attachment error: 413 for size limits, 415 for refused types.
pub(crate) fn attachment_error(e: AttachmentError) -> ApiError {
    match &e {
        AttachmentError::Refused(r) if r.is_size() => err(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
        AttachmentError::Refused(_) => err(StatusCode::UNSUPPORTED_MEDIA_TYPE, e.to_string()),
        AttachmentError::Sent => err(StatusCode::CONFLICT, e.to_string()),
        AttachmentError::NotFound => err(StatusCode::NOT_FOUND, e.to_string()),
        AttachmentError::Invalid(_) => err(StatusCode::BAD_REQUEST, e.to_string()),
        AttachmentError::Io(_) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn base_url(scope: &str) -> String {
    if scope == OVERSEER_SCOPE {
        "api/overseer/attachments".to_string()
    } else {
        format!("api/projects/{scope}/attachments")
    }
}

fn item_json(scope: &str, a: &Attachment) -> Value {
    let mut v = serde_json::to_value(a).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("url".into(), json!(format!("{}/{}", base_url(scope), a.id)));
    }
    v
}

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    /// The original file name (its extension decides the type, together with the content).
    #[serde(default)]
    pub(crate) name: Option<String>,
}

/// Store an upload (of a chat, an answer or, with `page`, an interactive page).
pub(crate) async fn store_upload(
    s: &AppState,
    p: &Principal,
    (scope, limits, archived): (String, AttachmentSettings, bool),
    page: Option<forge_engine::attachments::PageOwner>,
    q: UploadQuery,
    body: Bytes,
) -> ApiResult<Attachment> {
    if archived {
        return Err(err(StatusCode::CONFLICT, "the project is archived"));
    }
    let name = q.name.filter(|n| !n.trim().is_empty()).ok_or_else(|| err(StatusCode::BAD_REQUEST, "missing `name` (the file name)"))?;
    let (e, by, sc) = (s.engine.clone(), p.username.clone(), scope.clone());
    let saved = s.blocking(move || e.attachments().save_with(&sc, page.as_ref(), &name, &body, &by, &limits)).await?;
    match saved {
        Ok(a) => Ok(a),
        Err(e) => {
            if let AttachmentError::Refused(r) = &e {
                tracing::info!(scope, "attachment refused: {:?}", std::mem::discriminant(r));
            }
            Err(attachment_error(e))
        }
    }
}

async fn upload(s: &AppState, p: &Principal, ctx: (String, AttachmentSettings, bool), q: UploadQuery, body: Bytes) -> ApiResult<(StatusCode, Json<Value>)> {
    let scope = ctx.0.clone();
    let a = store_upload(s, p, ctx, None, q, body).await?;
    Ok((StatusCode::CREATED, Json(item_json(&scope, &a))))
}

async fn list(s: &AppState, (scope, limits, _): (String, AttachmentSettings, bool)) -> ApiResult<Json<Value>> {
    let (e, sc) = (s.engine.clone(), scope.clone());
    let items = s.blocking(move || e.attachments().list(&sc)).await?.map_err(attachment_error)?;
    let dir = s.engine.attachments().dir(&scope).map(|d| d.display().to_string()).unwrap_or_default();
    let total: u64 = items.iter().map(|a| a.size).sum();
    Ok(Json(json!({
        "dir": dir,
        "total_bytes": total,
        "limits": limits,
        "items": items.iter().map(|a| item_json(&scope, a)).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub(crate) struct DownloadQuery {
    /// `1`: open in the browser (text and PDF only).
    #[serde(default)]
    inline: Option<String>,
}

async fn download(s: &AppState, scope: String, att: String, q: DownloadQuery) -> ApiResult<Response> {
    let inline = q.inline.as_deref().is_some_and(|v| v == "1" || v == "true");
    let a = s.engine.attachments().get(&scope, &att).map_err(attachment_error)?;
    if inline && !matches!(a.kind, FileKind::Text | FileKind::Pdf) {
        return Err(err(StatusCode::BAD_REQUEST, "only text and PDF files can be previewed; download it instead"));
    }
    let path = s.engine.attachments().path(&scope, &att).map_err(attachment_error)?;
    let bytes = s.blocking(move || std::fs::read(path)).await?.map_err(|_| err(StatusCode::NOT_FOUND, "attachment deleted"))?;
    let (content_type, disposition) = match (inline, a.kind) {
        (true, FileKind::Text) => ("text/plain; charset=utf-8", "inline"),
        (true, _) => ("application/pdf", "inline"),
        _ => ("application/octet-stream", "attachment"),
    };
    let mut r = (StatusCode::OK, bytes).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(v) = HeaderValue::from_str(&content_disposition(disposition, &a.name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if inline && a.kind == FileKind::Text {
        // Text (HTML too) is shown as text, in a sandbox without scripts or loads.
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    } else if inline {
        // The browser's PDF viewer doesn't run in a sandboxed document; no loads from the PDF.
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; object-src 'self'; plugin-types application/pdf"));
    }
    Ok(r)
}

async fn delete(s: &AppState, p: &Principal, scope: String, att: String) -> ApiResult<Json<Value>> {
    let (e, sc) = (s.engine.clone(), scope.clone());
    let gone = s.blocking(move || e.attachments().delete(&sc, &att)).await?.map_err(attachment_error)?;
    tracing::info!(scope, id = %gone.id, "{} deleted an attachment", p.username);
    Ok(Json(json!({"ok": true, "id": gone.id})))
}

/// `Content-Disposition` with an ASCII fallback and the UTF-8 name (RFC 6266 / 5987).
pub(crate) fn content_disposition(kind: &str, name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%' | ';') || c == ' ' { c } else { '_' }).collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// Headers on every attachment response, errors included.
async fn secure_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    r
}

pub(crate) async fn upload_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let scope = project_scope(&s, &p, &id)?;
    upload(&s, &p, scope, q, body).await
}

pub(crate) async fn list_project(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &p, &id)?;
    list(&s, scope).await
}

pub(crate) async fn download_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, att)): Path<(String, String)>,
    Query(q): Query<DownloadQuery>,
) -> ApiResult<Response> {
    let (scope, ..) = project_scope(&s, &p, &id)?;
    download(&s, scope, att, q).await
}

pub(crate) async fn delete_project(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((id, att)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let (scope, ..) = project_scope(&s, &p, &id)?;
    delete(&s, &p, scope, att).await
}

pub(crate) async fn upload_overseer(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let scope = overseer_scope(&s, &p)?;
    upload(&s, &p, scope, q, body).await
}

pub(crate) async fn list_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    list(&s, scope).await
}

pub(crate) async fn download_overseer(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(att): Path<String>,
    Query(q): Query<DownloadQuery>,
) -> ApiResult<Response> {
    let (scope, ..) = overseer_scope(&s, &p)?;
    download(&s, scope, att, q).await
}

pub(crate) async fn delete_overseer(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(att): Path<String>) -> ApiResult<Json<Value>> {
    let (scope, ..) = overseer_scope(&s, &p)?;
    delete(&s, &p, scope, att).await
}

pub(crate) fn routes() -> Router<AppState> {
    let limit = axum::extract::DefaultBodyLimit::max(MAX_ATTACHMENT_UPLOAD);
    Router::new()
        .route("/projects/{id}/attachments", get(list_project).post(upload_project).layer(limit))
        .route("/projects/{id}/attachments/{att}", get(download_project).delete(delete_project))
        .route("/overseer/attachments", get(list_overseer).post(upload_overseer).layer(limit))
        .route("/overseer/attachments/{att}", get(download_overseer).delete(delete_overseer))
        .layer(axum::middleware::map_response(secure_headers))
}
