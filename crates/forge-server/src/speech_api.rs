//! Local speech-to-text (docs/design/page-speech-local.md, docs/speech.md):
//!
//! ```text
//! GET    /api/speech                           (viewer)    status of the local engine, no paths
//! POST   /api/speech/transcribe?lang=<tag>     (operator)  audio/wav (16 kHz mono 16-bit) -> {text, duration_ms, model}
//! GET    /api/speech/settings                  (admin)
//! PUT    /api/speech/settings                  (admin)     a patch of the settings
//! POST   /api/speech/models/{name}/download    (admin)     starts a checksummed download of a catalogue model
//! DELETE /api/speech/models/{name}             (admin)
//! ```
//!
//! PRIVACY: the request body of `transcribe` is audio. It is read into memory, handed to the
//! service and dropped. Nothing here may log it, store it, or echo it (or the transcript) in an
//! error. Forge has no request-body logging layer; do not add one for these routes.

use crate::auth::Principal;
use crate::{err, ApiError, ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use forge_engine::speech::settings::SettingsPatch;
use forge_engine::speech::{wav, SpeechError};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/speech", get(status))
        .route(
            "/speech/transcribe",
            post(transcribe).layer(DefaultBodyLimit::max(wav::MAX_BYTES + 1024)),
        )
        .route("/speech/settings", get(get_settings).put(put_settings))
        .route("/speech/models/{name}/download", post(start_download))
        .route("/speech/models/{name}", delete(delete_model))
}

/// The HTTP form of a speech error. `Retry-After` is added by [`fail`].
fn api_error(e: &SpeechError) -> ApiError {
    let msg = e.to_string();
    match e {
        SpeechError::NotSetUp(problem) => ApiError::Body(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": msg, "code": "not_set_up", "problem": problem}),
        ),
        SpeechError::BadWav(_) => err(StatusCode::BAD_REQUEST, msg),
        SpeechError::TooLarge(_) => err(StatusCode::PAYLOAD_TOO_LARGE, msg),
        SpeechError::Language(_) => err(StatusCode::UNPROCESSABLE_ENTITY, msg),
        SpeechError::UserBusy => ApiError::Coded(StatusCode::CONFLICT, "user_busy", msg),
        SpeechError::Busy => ApiError::Coded(StatusCode::SERVICE_UNAVAILABLE, "busy", msg),
        SpeechError::RateLimited => {
            ApiError::Coded(StatusCode::TOO_MANY_REQUESTS, "rate_limited", msg)
        }
        SpeechError::Timeout => err(StatusCode::GATEWAY_TIMEOUT, msg),
        SpeechError::Engine(_) => err(StatusCode::BAD_GATEWAY, msg),
        SpeechError::NotFound(_) => err(StatusCode::NOT_FOUND, msg),
        SpeechError::Conflict(_) => err(StatusCode::CONFLICT, msg),
        SpeechError::Internal(_) => err(StatusCode::INTERNAL_SERVER_ERROR, msg),
    }
}

fn fail(e: SpeechError) -> Response {
    let retry = match e {
        SpeechError::Busy => Some("2"),
        SpeechError::RateLimited => Some("10"),
        _ => None,
    };
    let mut res = api_error(&e).into_response();
    if let Some(r) = retry {
        res.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static(r));
    }
    res
}

async fn status(State(s): State<AppState>) -> Json<Value> {
    let local = s.engine.speech().status().await;
    Json(json!({ "local": local }))
}

#[derive(Deserialize)]
struct TranscribeQuery {
    lang: Option<String>,
}

/// `audio/wav` (also the usual aliases), parameters ignored.
fn is_wav(headers: &HeaderMap) -> bool {
    let Some(ct) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let base = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave"
    )
}

async fn transcribe(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<TranscribeQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_wav(&headers) {
        return err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send the clip as audio/wav (16 kHz, mono, 16-bit)",
        )
        .into_response();
    }
    if q.lang.as_ref().is_some_and(|l| l.len() > 35) {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "lang is not a language tag",
        )
        .into_response();
    }
    // The body is moved into the service and dropped there; only a copy of its bytes lives in the call.
    match s
        .engine
        .speech()
        .transcribe(&p.username, body.to_vec(), q.lang.as_deref())
        .await
    {
        Ok(t) => {
            let mut res = Json(t).into_response();
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res
        }
        Err(e) => fail(e),
    }
}

async fn get_settings(State(s): State<AppState>) -> Json<Value> {
    let view = s.engine.speech().settings_view().await;
    Json(serde_json::to_value(view).unwrap_or(Value::Null))
}

async fn put_settings(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let patch: SettingsPatch = serde_json::from_value(body).map_err(|e| {
        err(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid settings: {e} (fields: enabled, binary, model, threads, gpu)"),
        )
    })?;
    let speech = s.engine.speech();
    speech
        .update_settings(&patch)
        .map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    let view = speech.settings_view().await;
    Ok(Json(serde_json::to_value(view).unwrap_or(Value::Null)))
}

async fn start_download(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    s.engine
        .speech()
        .start_download(&name)
        .map_err(|e| api_error(&e))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"ok": true, "model": name})),
    ))
}

async fn delete_model(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    s.engine
        .speech()
        .delete_model(&name)
        .map_err(|e| api_error(&e))?;
    Ok(Json(json!({"ok": true})))
}
