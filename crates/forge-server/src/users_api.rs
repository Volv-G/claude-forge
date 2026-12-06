//! `/api/auth/...` and `/api/users`: login, sessions, passwords and user administration.

use crate::auth::{self, LoginError, Principal, Role};
use crate::{err, ApiResult, AppState};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;

async fn me(State(s): State<AppState>, principal: Option<Extension<Principal>>) -> Json<Value> {
    match principal {
        Some(Extension(p)) => Json(json!({
            "authenticated": true,
            "auth_enabled": s.auth.enabled(),
            "user": {"username": p.username, "role": p.role},
            "policy": {
                "inline_pipelines_role": s.opts.inline_pipelines_role,
                "prime_role": s.opts.prime_role,
                "workspace_roots": s.opts.workspace_roots,
                "default_workspace": s.engine.config().default_workspace,
                "session_dirs": s.opts.session_dirs,
            },
        })),
        None => Json(json!({"authenticated": false, "auth_enabled": s.auth.enabled()})),
    }
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(s): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> ApiResult<Response> {
    let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
    if !s.auth.enabled() {
        return Err(err(StatusCode::BAD_REQUEST, "authentication is not enabled on this server"));
    }
    let ip = auth::client_ip(&headers, peer);
    let (auth, username, password) = (s.auth.clone(), b.username.trim().to_string(), b.password);
    match s.blocking(move || auth.login(&username, &password, ip)).await? {
        Ok((user, token)) => {
            let cookie = s.auth.session_cookie(&token, auth::is_https(&headers));
            let body = Json(json!({"user": {"username": user.username, "role": user.role}}));
            Ok(([(header::SET_COOKIE, cookie)], body).into_response())
        }
        Err(LoginError::Invalid) => Err(err(StatusCode::UNAUTHORIZED, "invalid username or password")),
        Err(LoginError::Locked(secs)) => Err(err(
            StatusCode::TOO_MANY_REQUESTS,
            format!("too many failed attempts; try again in {} min", (secs + 59) / 60),
        )),
    }
}

async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        s.auth.sessions.revoke(&token);
    }
    let cookie = s.auth.clear_cookie(auth::is_https(&headers));
    ([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response()
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<PasswordBody>,
) -> ApiResult<Json<Value>> {
    if p.method == auth::AuthMethod::Open {
        return Err(err(StatusCode::BAD_REQUEST, "authentication is not enabled"));
    }
    let (auth, username) = (s.auth.clone(), p.username.clone());
    let verified = s.blocking(move || auth.users.authenticate(&username, &b.current).is_some()).await?;
    if !verified {
        return Err(err(StatusCode::FORBIDDEN, "current password is wrong"));
    }
    let (auth, username, new) = (s.auth.clone(), p.username.clone(), b.new);
    s.blocking(move || auth.users.update(&username, None, Some(&new), None)).await?.map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} changed their password", p.username);
    Ok(Json(json!({"ok": true})))
}

async fn list_tokens(State(s): State<AppState>, Extension(p): Extension<Principal>) -> Json<Value> {
    Json(json!({"tokens": s.auth.tokens.list(&p.username)}))
}

#[derive(Deserialize)]
struct NewToken {
    name: String,
    #[serde(default)]
    expires_days: Option<u32>,
}

async fn create_token(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<NewToken>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    match p.method {
        auth::AuthMethod::Open => return Err(err(StatusCode::BAD_REQUEST, "authentication is not enabled")),
        // A leaked token must not mint tokens that outlive its revocation.
        auth::AuthMethod::Token => return Err(err(StatusCode::FORBIDDEN, "create API tokens from the Forge UI")),
        _ => {}
    }
    let (auth, username) = (s.auth.clone(), p.username.clone());
    let (info, token) = s
        .blocking(move || auth.tokens.create(&username, &b.name, b.expires_days))
        .await?
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} created API token {} ({})", p.username, info.id, info.name);
    Ok((StatusCode::CREATED, Json(json!({"token": token, "info": info}))))
}

async fn revoke_token(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (auth, username, tid) = (s.auth.clone(), p.username.clone(), id.clone());
    let found = s.blocking(move || auth.tokens.revoke(&username, &tid)).await?.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !found {
        return Err(err(StatusCode::NOT_FOUND, "no such API token"));
    }
    tracing::info!("{} revoked API token {id}", p.username);
    Ok(Json(json!({"ok": true})))
}

async fn list_users(State(s): State<AppState>) -> Json<Value> {
    Json(json!(s.auth.users.list()))
}

#[derive(Deserialize)]
struct NewUser {
    username: String,
    password: String,
    role: Role,
}

async fn add_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<NewUser>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let info = s.auth.users.add(b.username.trim(), &b.password, b.role).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    tracing::info!("{} created user {} ({})", p.username, info.username, info.role);
    Ok((StatusCode::CREATED, Json(json!(info))))
}

#[derive(Deserialize)]
struct UserPatch {
    #[serde(default)]
    role: Option<Role>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    disabled: Option<bool>,
}

async fn update_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    Json(b): Json<UserPatch>,
) -> ApiResult<Json<Value>> {
    let info = s
        .auth
        .users
        .update(&name, b.role, b.password.as_deref(), b.disabled)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    // Role changes, password resets and disabling end existing sessions.
    if b.password.is_some() || b.disabled == Some(true) || b.role.is_some() {
        s.auth.sessions.revoke_user(&name);
    }
    tracing::info!("{} updated user {name}", p.username);
    Ok(Json(json!(info)))
}

async fn delete_user(
    State(s): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    if name.eq_ignore_ascii_case(&p.username) {
        return Err(err(StatusCode::BAD_REQUEST, "you can't delete your own account"));
    }
    s.auth.users.remove(&name).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    s.auth.sessions.revoke_user(&name);
    s.auth.tokens.revoke_user(&name);
    tracing::info!("{} deleted user {name}", p.username);
    Ok(Json(json!({"ok": true})))
}

/// The `/api` routes of this module.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/me", get(me))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/password", post(change_password))
        .route("/auth/tokens", get(list_tokens).post(create_token))
        .route("/auth/tokens/{id}", delete(revoke_token))
        .route("/users", get(list_users).post(add_user))
        .route("/users/{name}", patch(update_user).delete(delete_user))
}
