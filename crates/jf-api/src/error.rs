use axum::response::{IntoResponse, Response};
use axum::Json;
use http::StatusCode;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    #[error("not found: {0}")]
    NotFound(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("bad gateway: {0}")]
    BadGateway(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// A `403` whose message says why (unlike `Forbidden`, which says only "forbidden").
    #[error("{0}")]
    Refused(String),
    /// A `500` whose message is shown, for failures the admin can fix, such as a read-only
    /// media folder.
    #[error("{0}")]
    Storage(String),
    /// A `503` with `Retry-After: 10`, for capacity limits such as busy transcode slots.
    #[error("service unavailable: {0}")]
    ServiceUnavailable(String),
    #[error("auth error: {0}")]
    Auth(#[from] jf_auth::AuthError),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("internal error: {0}")]
    Internal(#[from] anyhow::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let ApiError::Auth(jf_auth::AuthError::RateLimited { retry_after_secs }) = &self {
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": "Too many login attempts" })),
            )
                .into_response();
            if let Ok(v) = http::HeaderValue::from_str(&retry_after_secs.to_string()) {
                resp.headers_mut().insert(http::header::RETRY_AFTER, v);
            }
            return resp;
        }
        let (status, msg) = match &self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, self.to_string()),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, self.to_string()),
            ApiError::NotFound(_) => (StatusCode::NOT_FOUND, self.to_string()),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, self.to_string()),
            ApiError::BadGateway(_) => (StatusCode::BAD_GATEWAY, self.to_string()),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, self.to_string()),
            ApiError::Refused(msg) => (StatusCode::FORBIDDEN, msg.clone()),
            ApiError::Storage(msg) => {
                tracing::error!(error = %msg, "storage error");
                (StatusCode::INTERNAL_SERVER_ERROR, msg.clone())
            }
            ApiError::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, msg.clone()),
            ApiError::Auth(jf_auth::AuthError::InvalidCredentials) => {
                (StatusCode::UNAUTHORIZED, "Invalid username or password".to_string())
            }
            ApiError::Auth(jf_auth::AuthError::InvalidPassword(msg)) => {
                (StatusCode::BAD_REQUEST, msg.to_string())
            }
            ApiError::Auth(jf_auth::AuthError::Unauthorized) => {
                (StatusCode::UNAUTHORIZED, "Unauthorized".to_string())
            }
            ApiError::Auth(jf_auth::AuthError::UserDisabled) => {
                (StatusCode::FORBIDDEN, "User is disabled".to_string())
            }
            ApiError::Auth(_) | ApiError::Db(_) | ApiError::Internal(_) => {
                tracing::error!(error = %self, "internal API error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".to_string(),
                )
            }
        };
        let mut resp = (status, Json(json!({ "error": msg }))).into_response();
        if matches!(self, ApiError::ServiceUnavailable(_)) {
            resp.headers_mut().insert(
                http::header::RETRY_AFTER,
                http::HeaderValue::from_static("10"),
            );
        }
        resp
    }
}
