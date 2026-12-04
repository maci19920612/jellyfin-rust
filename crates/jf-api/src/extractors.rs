use axum::extract::FromRequestParts;
use http::request::Parts;
use http::HeaderMap;
use jf_auth::{parse_auth_header, ClientAuthInfo};
use jf_db::{SessionRow, UserRow};

use crate::error::ApiError;
use crate::state::AppState;

pub fn extract_client_info(headers: &HeaderMap, query: Option<&str>) -> ClientAuthInfo {
    let mut info = headers
        .get("authorization")
        .or_else(|| headers.get("x-emby-authorization"))
        .and_then(|v| v.to_str().ok())
        .and_then(parse_auth_header)
        .unwrap_or_default();

    if info.token.is_none() {
        info.token = headers
            .get("x-emby-token")
            .or_else(|| headers.get("x-mediabrowser-token"))
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    if info.token.is_none()
        && let Some(q) = query
    {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let kl = k.to_ascii_lowercase();
                if (kl == "api_key" || kl == "apikey" || kl == "token") && !v.is_empty() {
                    info.token = Some(v.to_string());
                    break;
                }
            }
        }
    }

    info
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: UserRow,
    pub session: SessionRow,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let info = extract_client_info(&parts.headers, parts.uri.query());
        let token = info.token.ok_or(ApiError::Unauthorized)?;
        let (user, session) = jf_auth::authenticate_token(&state.db, &token).await?;
        Ok(AuthUser { user, session })
    }
}

#[derive(Debug, Clone)]
pub struct MaybeAuthUser(pub Option<AuthUser>);

impl FromRequestParts<AppState> for MaybeAuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let info = extract_client_info(&parts.headers, parts.uri.query());
        let Some(token) = info.token else {
            return Ok(MaybeAuthUser(None));
        };
        match jf_auth::authenticate_token(&state.db, &token).await {
            Ok((user, session)) => Ok(MaybeAuthUser(Some(AuthUser { user, session }))),
            Err(_) => Ok(MaybeAuthUser(None)),
        }
    }
}
