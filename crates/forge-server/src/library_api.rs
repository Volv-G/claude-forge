//! The pipeline library over REST (`/api/library...`, project copies under
//! `/api/projects/{id}/pipelines/{name}`) and the helpers the MCP tools of Prime and the
//! overseer share. docs/design/pipeline-library.md, sections 2.10 and 2.11.
//!
//! Reads need viewer; writes need admin (the path guard, `required_role` in `lib.rs`).

use crate::auth::Principal;
use crate::{err, ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use forge_engine::library::{FileLibrary, PipelineEntry};
use forge_engine::shared_library::{DeleteMode, EntryKind, LibraryActor, Owner, PublishRequest};
use forge_engine::EngineError;
use forge_pipeline::library::{base_name, Scope};
use serde::Deserialize;
use serde_json::{json, Value};

/// A listed entry, as REST and MCP return it.
pub(crate) fn entry_json(e: &PipelineEntry) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or_default();
    v["problems"] = json!(e.diagnostics.iter().map(|d| format!("{}: {}", d.path, d.message)).collect::<Vec<_>>());
    v
}

fn parse_scope(s: Option<&str>) -> Result<Option<Scope>, String> {
    match s.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
        None => Ok(None),
        Some(s) => Scope::parse(s).map(Some).ok_or_else(|| format!("unknown scope `{s}` (all, project, shared, library, builtin)")),
    }
}

fn parse_kind(s: Option<&str>) -> Result<Option<EntryKind>, String> {
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some("pipeline") => Ok(Some(EntryKind::Pipeline)),
        Some("component") => Ok(Some(EntryKind::Component)),
        Some(k) => Err(format!("unknown kind `{k}` (pipeline, component)")),
    }
}

/// The library as `project` sees it, or the neutral view.
fn view(s: &AppState, project: Option<&str>) -> Result<FileLibrary, String> {
    match project.filter(|p| !p.is_empty()) {
        Some(p) if s.engine.projects().get(p).is_none() => Err(format!("project `{p}` not found")),
        Some(p) => Ok(s.engine.project_library(p)),
        None => Ok(s.engine.library()),
    }
}

/// Every entry of the view, filtered by scope and kind (`{pipelines: [...]}`).
pub(crate) fn list(s: &AppState, project: Option<&str>, scope: Option<&str>, kind: Option<&str>) -> Result<Value, String> {
    let (scope, kind) = (parse_scope(scope)?, parse_kind(kind)?);
    let lib = view(s, project)?;
    let builtin = s.engine.builtin_library();
    let entries: Vec<Value> = lib
        .list_entries()
        .iter()
        .filter(|e| scope.is_none_or(|sc| sc == e.scope) && kind.is_none_or(|k| k == e.kind))
        .map(|e| {
            let mut v = entry_json(e);
            if e.scope == Scope::Project {
                if let Some(c) = forge_engine::library::compare_to_builtin(&lib, &builtin, &e.name) {
                    v["compared_to_builtin"] = serde_json::to_value(c).unwrap_or_default();
                }
            }
            v
        })
        .collect();
    Ok(json!({"pipelines": entries}))
}

/// One pipeline by reference in a view: its text and diagnostics, its scope, version and
/// canonical id, what it shadows, and for shared ones the owner and versions.
pub(crate) fn get_one(s: &AppState, project: Option<&str>, r: &str) -> Result<Value, String> {
    let lib = view(s, project)?;
    let d = lib.pipeline(r).ok_or_else(|| lib.resolve_error(r).unwrap_or_else(|| format!("pipeline `{r}` not found")))?;
    let shadows: Vec<String> = lib.list_entries().into_iter().filter(|e| e.name == d.name && e.canonical != d.canonical && e.shadowed_by.is_some()).map(|e| e.canonical).collect();
    let mut v = json!({
        "name": d.name,
        "yaml": d.yaml,
        "problems": d.diagnostics,
        "scope": d.scope,
        "version": d.version,
        "canonical": d.canonical,
        "shadows": if lib.canonical_pipeline(&d.name).ok().as_deref() == Some(d.canonical.as_str()) { shadows } else { vec![] },
    });
    if d.scope == Scope::Shared {
        if let Some(meta) = s.engine.shared_library().meta(&d.name) {
            v["owner"] = serde_json::to_value(&meta.owner).unwrap_or_default();
            v["latest"] = json!(meta.latest);
            v["versions"] = serde_json::to_value(&meta.versions).unwrap_or_default();
        }
    }
    Ok(v)
}

/// Publish from MCP arguments `{name?, yaml?, from_project?, kind?, notes?, shadow?, owner?}`.
/// `from_project` (Prime) publishes the project's own copy of `name`.
pub(crate) fn publish(s: &AppState, actor: LibraryActor, a: &Value) -> Result<Value, String> {
    let name = a.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty());
    let from_project = a.get("from_project").and_then(Value::as_bool).unwrap_or(false);
    let text = match (a.get("yaml").and_then(Value::as_str).filter(|y| !y.trim().is_empty()), from_project, &actor) {
        (Some(_), true, _) => return Err("give `yaml` or `from_project`, not both".into()),
        (Some(y), false, _) => y.to_string(),
        (None, true, LibraryActor::Prime { project }) => {
            let name = name.ok_or("`from_project` needs `name`")?;
            s.engine.project_pipelines(project).pipeline(name).ok_or_else(|| format!("this project has no pipeline `{name}`"))?.yaml
        }
        (None, true, _) => return Err("`from_project` is only for a project's Prime".into()),
        (None, false, _) => return Err("give `yaml` (or `from_project: true` with `name`)".into()),
    };
    let name = match name {
        Some(n) => n.to_string(),
        None => forge_pipeline::parse_component(&text).ok().and_then(|s| s.name).ok_or("give a `name` (or set `name:` in the YAML)")?,
    };
    let owner = match a.get("owner").and_then(Value::as_str) {
        Some(o) => Some(owner_of(s, o)?),
        None => None,
    };
    let req = PublishRequest {
        kind: parse_kind(a.get("kind").and_then(Value::as_str))?,
        name,
        text,
        notes: a.get("notes").and_then(Value::as_str).unwrap_or_default().to_string(),
        actor: actor.clone(),
        shadow: a.get("shadow").and_then(Value::as_bool).unwrap_or(false),
        owner,
    };
    let p = s.engine.publish_shared(req).map_err(|e| e.message().to_string())?;
    if let (LibraryActor::Prime { project }, false) = (&actor, p.unchanged) {
        s.chat.notice(project, format!("Prime published `{}` to the shared library", p.canonical), "info", None);
    }
    Ok(serde_json::to_value(&p).unwrap_or_default())
}

fn owner_of(s: &AppState, o: &str) -> Result<Owner, String> {
    let owner = Owner::parse(o.trim());
    if let Owner::Project { project } = &owner {
        if s.engine.projects().get(project).is_none() {
            return Err(format!("owner: project `{project}` not found (or use `forge`)"));
        }
    }
    Ok(owner)
}

/// Delete a shared version (or every version with `None`).
pub(crate) fn delete(s: &AppState, actor: LibraryActor, name: &str, version: Option<u32>, mode: DeleteMode) -> Result<Value, String> {
    let d = s.engine.delete_shared(name, version, &actor, mode).map_err(|e| e.message().to_string())?;
    if let LibraryActor::Prime { project } = &actor {
        s.chat.notice(project, format!("Prime deleted `{name}` v{} from the shared library", d.deleted.versions.iter().map(u32::to_string).collect::<Vec<_>>().join(", v")), "info", None);
    }
    Ok(serde_json::to_value(&d).unwrap_or_default())
}

fn bad(m: String) -> crate::ApiError {
    if m.contains("not found") {
        err(StatusCode::NOT_FOUND, m)
    } else if m.contains("owned by") || m.contains("pinned by") || m.contains("only admins") || m.contains("would hide") || m.contains("holds a") {
        err(StatusCode::CONFLICT, m)
    } else {
        err(StatusCode::BAD_REQUEST, m)
    }
}

#[derive(Deserialize, Default)]
struct ListQuery {
    project: Option<String>,
    scope: Option<String>,
    kind: Option<String>,
}

async fn list_library(State(s): State<AppState>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
    list(&s, q.project.as_deref(), q.scope.as_deref(), q.kind.as_deref()).map(Json).map_err(bad)
}

async fn shared_meta(State(s): State<AppState>, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    let meta = s.engine.shared_library().meta(&name).ok_or_else(|| EngineError::NotFound(format!("shared `{name}` not found")))?;
    let mut v = serde_json::to_value(&meta).unwrap_or_default();
    v["pinned_by"] = json!(s.engine.shared_pins(&name).into_iter().map(|(p, v)| json!({"project": p, "version": v})).collect::<Vec<_>>());
    Ok(Json(v))
}

async fn shared_version(State(s): State<AppState>, Path((name, version)): Path<(String, u32)>) -> ApiResult<Json<Value>> {
    let r = format!("shared/{name}@{version}");
    let d = s.engine.library().pipeline(&r).ok_or_else(|| EngineError::NotFound(format!("shared `{name}` has no version {version}")))?;
    Ok(Json(serde_json::to_value(d).unwrap_or_default()))
}

#[derive(Deserialize)]
struct PublishBody {
    yaml: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    shadow: bool,
    #[serde(default)]
    owner: Option<String>,
}

async fn publish_shared(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(name): Path<String>, Json(b): Json<PublishBody>) -> ApiResult<(StatusCode, Json<Value>)> {
    let a = json!({"name": name, "yaml": b.yaml, "kind": b.kind, "notes": b.notes, "shadow": b.shadow, "owner": b.owner});
    let out = publish(&s, LibraryActor::Admin { user: p.username.clone() }, &a).map_err(bad)?;
    tracing::info!("{} published {}", p.username, out["canonical"].as_str().unwrap_or_default());
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize, Default)]
struct DeleteQuery {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    purge: bool,
}

async fn delete_shared_all(State(s): State<AppState>, Extension(p): Extension<Principal>, Path(name): Path<String>, Query(q): Query<DeleteQuery>) -> ApiResult<Json<Value>> {
    delete(&s, LibraryActor::Admin { user: p.username }, &name, None, DeleteMode { force: q.force, purge: q.purge }).map(Json).map_err(bad)
}

async fn delete_shared_version(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((name, version)): Path<(String, u32)>, Query(q): Query<DeleteQuery>) -> ApiResult<Json<Value>> {
    delete(&s, LibraryActor::Admin { user: p.username }, &name, Some(version), DeleteMode { force: q.force, purge: q.purge }).map(Json).map_err(bad)
}

#[derive(Deserialize)]
pub(crate) struct SaveBody {
    yaml: String,
}

/// `PUT /projects/{id}/pipelines/{name}`: save a project copy (the validation of Prime's `save_pipeline`).
pub(crate) async fn save_project_pipeline(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, name)): Path<(String, String)>, Json(b): Json<SaveBody>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(crate::error::not_found(&id));
    }
    let (name, warnings) = s.engine.save_project_pipeline(&id, Some(base_name(&name)), &b.yaml).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    s.chat.notice(&id, format!("{} saved pipeline `{name}`", p.username), "info", None);
    Ok(Json(json!({"saved": name, "warnings": warnings})))
}

/// `DELETE /projects/{id}/pipelines/{name}`: delete a project copy.
pub(crate) async fn delete_project_pipeline(State(s): State<AppState>, Extension(p): Extension<Principal>, Path((id, name)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if s.engine.projects().get(&id).is_none() {
        return Err(crate::error::not_found(&id));
    }
    match s.engine.projects().delete_pipeline(&id, &name) {
        Ok(true) => {
            s.chat.notice(&id, format!("{} deleted pipeline `{name}`", p.username), "info", None);
            Ok(Json(json!({"deleted": name})))
        }
        Ok(false) => Err(err(StatusCode::NOT_FOUND, format!("pipeline `{name}` not found in project `{id}`"))),
        Err(e) => Err(err(StatusCode::BAD_REQUEST, format!("{e:#}"))),
    }
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/library", get(list_library))
        .route("/library/shared/{name}", get(shared_meta).post(publish_shared).delete(delete_shared_all))
        .route("/library/shared/{name}/{v}", get(shared_version).delete(delete_shared_version))
}
