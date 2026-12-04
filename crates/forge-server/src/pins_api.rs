//! Pinned resources over REST (docs/design/pins.md section 6): the pins of a project under
//! `/api/projects/{id}/pins` and the overseer's under `/api/overseer/pins` (prime role).
//!
//! Reads need viewer and writes operator (the path guard). Writes are made by the logged-in user.

use crate::auth::Principal;
use crate::support::{require, Need};
use crate::{err, ApiError, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use forge_engine::events::{Actor, ActorKind};
use forge_engine::pins::parse::parse_ref;
use forge_engine::pins::{Caller, NewPin, PinError, PinPatch, Scope};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn pin_err(e: PinError) -> ApiError {
    match e {
        PinError::Invalid(m) => err(StatusCode::BAD_REQUEST, m),
        PinError::NotFound(m) => err(StatusCode::NOT_FOUND, m),
        PinError::Conflict(m) => err(StatusCode::CONFLICT, m),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct ListQuery {
    label: Option<String>,
    kind: Option<String>,
}

#[derive(Deserialize)]
struct CreateBody {
    #[serde(rename = "ref")]
    reference: String,
    title: Option<String>,
    note: Option<String>,
    labels: Option<Vec<String>>,
    position: Option<usize>,
}

#[derive(Deserialize, Default)]
struct PatchBody {
    title: Option<String>,
    note: Option<String>,
    labels: Option<Vec<String>>,
    position: Option<usize>,
}

fn body<T: serde::de::DeserializeOwned>(v: Value) -> ApiResult<T> {
    serde_json::from_value(v).map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))
}

fn project_scope(s: &AppState, id: &str) -> ApiResult<Scope> {
    if s.engine.projects().get(id).is_none() {
        return Err(err(StatusCode::NOT_FOUND, format!("project `{id}` not found")));
    }
    Ok(Scope::Project(id.to_string()))
}

fn overseer_scope(s: &AppState, p: &Principal) -> ApiResult<Scope> {
    require(s, p, Need::Prime, "the overseer's pins require")?;
    Ok(Scope::Overseer)
}

async fn list_in(s: AppState, scope: Scope, q: ListQuery) -> ApiResult<Json<Value>> {
    let (engine, resolver) = (s.engine.clone(), s.pin_resolver.clone());
    let pins = s
        .blocking(move || {
            let mut pins = engine.pins().list(&scope)?;
            if let Some(l) = q.label.as_deref().map(str::to_lowercase) {
                pins.retain(|p| p.labels.iter().any(|x| x.to_lowercase() == l));
            }
            if let Some(k) = q.kind.as_deref() {
                pins.retain(|p| p.target.kind() == k);
            }
            Ok::<_, PinError>(resolver.views(&pins, false))
        })
        .await?
        .map_err(pin_err)?;
    Ok(Json(json!({"pins": pins})))
}

async fn get_in(s: AppState, scope: Scope, id: String) -> ApiResult<Json<Value>> {
    let (engine, resolver) = (s.engine.clone(), s.pin_resolver.clone());
    let view = s
        .blocking(move || {
            let pin = engine.pins().get(&scope, &id)?;
            Ok::<_, PinError>(resolver.view(&pin, true))
        })
        .await?
        .map_err(pin_err)?;
    Ok(Json(view))
}

async fn create_in(s: AppState, p: Principal, scope: Scope, raw: Value) -> ApiResult<(StatusCode, Json<Value>)> {
    let b: CreateBody = body(raw)?;
    let (engine, resolver) = (s.engine.clone(), s.pin_resolver.clone());
    let by = Actor::new(ActorKind::User, p.username);
    let (view, created) = s
        .blocking(move || {
            let parsed = parse_ref(&b.reference, &scope, &Caller::User)?;
            let prepared = resolver.prepare(&scope, parsed)?;
            let new = NewPin { target: Some(prepared.target), title: b.title.or(prepared.title), note: b.note, labels: b.labels, position: b.position };
            let (pin, created) = engine.pins().add(&scope, new, by, None, &|_| true)?;
            Ok::<_, PinError>((resolver.view(&pin, true), created))
        })
        .await?
        .map_err(pin_err)?;
    Ok((if created { StatusCode::CREATED } else { StatusCode::OK }, Json(view)))
}

async fn patch_in(s: AppState, scope: Scope, id: String, raw: Value) -> ApiResult<Json<Value>> {
    let b: PatchBody = body(raw)?;
    let (engine, resolver) = (s.engine.clone(), s.pin_resolver.clone());
    let view = s
        .blocking(move || {
            let pin = engine.pins().update(&scope, &id, PinPatch { title: b.title, note: b.note, labels: b.labels, position: b.position })?;
            Ok::<_, PinError>(resolver.view(&pin, true))
        })
        .await?
        .map_err(pin_err)?;
    Ok(Json(view))
}

async fn delete_in(s: AppState, p: Principal, scope: Scope, id: String) -> ApiResult<Json<Value>> {
    let engine = s.engine.clone();
    s.blocking(move || engine.pins().remove(&scope, &id, Actor::new(ActorKind::User, p.username), None)).await?.map_err(pin_err)?;
    Ok(Json(json!({"ok": true})))
}

async fn list(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    list_in(s, scope, q).await
}

async fn create(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(raw): Json<Value>) -> ApiResult<(StatusCode, Json<Value>)> {
    let scope = project_scope(&s, &id)?;
    create_in(s, p, scope, raw).await
}

async fn get_one(State(s): State<AppState>, Path((id, pin)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    get_in(s, scope, pin).await
}

async fn patch(State(s): State<AppState>, Path((id, pin)): Path<(String, String)>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    patch_in(s, scope, pin, raw).await
}

async fn delete(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, pin)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let scope = project_scope(&s, &id)?;
    delete_in(s, p, scope, pin).await
}

async fn o_list(State(s): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    list_in(s, scope, q).await
}

async fn o_create(State(s): State<AppState>, Extension(p): Extension<Principal>, Json(raw): Json<Value>) -> ApiResult<(StatusCode, Json<Value>)> {
    let scope = overseer_scope(&s, &p)?;
    create_in(s, p, scope, raw).await
}

async fn o_get(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(pin): Path<String>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    get_in(s, scope, pin).await
}

async fn o_patch(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(pin): Path<String>, Json(raw): Json<Value>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    patch_in(s, scope, pin, raw).await
}

async fn o_delete(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(pin): Path<String>) -> ApiResult<Json<Value>> {
    let scope = overseer_scope(&s, &p)?;
    delete_in(s, p, scope, pin).await
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/pins", get(list).post(create))
        .route("/projects/{id}/pins/{pin}", get(get_one).patch(patch).delete(delete))
        .route("/overseer/pins", get(o_list).post(o_create))
        .route("/overseer/pins/{pin}", get(o_get).patch(o_patch).delete(o_delete))
}
