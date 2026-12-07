//! The error type of the HTTP handlers and its JSON mapping.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use forge_engine::{ChatError, EngineError, LibraryError, PageError, ProjectError};
use serde_json::json;

pub(crate) enum ApiError {
    Engine(EngineError),
    Status(StatusCode, String),
    /// A refusal with a stable reason for clients: `{"error": <message>, "code": <code>}`.
    Coded(StatusCode, &'static str, String),
    /// A refusal with a JSON body of its own (`{"error": …, …}`).
    Body(StatusCode, serde_json::Value),
}

pub(crate) fn err(status: StatusCode, msg: impl Into<String>) -> ApiError {
    ApiError::Status(status, msg.into())
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError::Engine(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = match &self {
            ApiError::Engine(EngineError::NotFound(m)) => (StatusCode::NOT_FOUND, json!({"error": m})),
            ApiError::Engine(EngineError::Conflict(m)) => (StatusCode::CONFLICT, json!({"error": m})),
            ApiError::Engine(EngineError::Invalid { message, diagnostics }) => {
                (StatusCode::BAD_REQUEST, json!({"error": message, "diagnostics": diagnostics}))
            }
            ApiError::Engine(EngineError::Internal(e)) => {
                (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": format!("{e:#}")}))
            }
            ApiError::Status(s, m) => (*s, json!({"error": m})),
            ApiError::Coded(s, code, m) => (*s, json!({"error": m, "code": code})),
            ApiError::Body(s, b) => (*s, b.clone()),
        };
        (status, Json(body)).into_response()
    }
}

pub(crate) fn not_found(id: &str) -> ApiError {
    EngineError::NotFound(format!("project `{id}` not found")).into()
}

macro_rules! api_error_from {
    ($($ty:ident),+) => {$(
        impl From<$ty> for ApiError {
            fn from(e: $ty) -> Self {
                let (status, m) = match e {
                    $ty::NotFound(m) => (StatusCode::NOT_FOUND, m),
                    $ty::Invalid(m) => (StatusCode::BAD_REQUEST, m),
                    $ty::Conflict(m) => (StatusCode::CONFLICT, m),
                    $ty::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
                };
                err(status, m)
            }
        }
    )+};
}

api_error_from!(ProjectError, PageError, ChatError, LibraryError);
