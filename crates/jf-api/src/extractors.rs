use std::time::{Duration, SystemTime};

use axum::extract::FromRequestParts;
use http::request::Parts;
use http::HeaderMap;
use jf_auth::stream_token::{self, StreamClaims, StreamScope};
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

/// The credentials of a request for media that players fetch by URL alone: streams, HLS
/// playlists and segments, subtitles, images and Live TV streams. A session token or API key
/// counts as it does for [`AuthUser`]; failing that, a `stream_token` query parameter (see
/// `jf_auth::stream_token`). Handlers resolve the user with an `authorize_*` method, which checks
/// a stream token's scope.
#[derive(Debug, Clone)]
pub enum MediaAuth {
    Session(AuthUser),
    Stream(StreamClaims),
}

impl FromRequestParts<AppState> for MediaAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query();
        let session_error = match extract_client_info(&parts.headers, query).token {
            Some(token) => match jf_auth::authenticate_token(&state.db, &token).await {
                Ok((user, session)) => return Ok(Self::Session(AuthUser { user, session })),
                Err(e) => Some(e),
            },
            None => None,
        };
        if let Some(token) = query.and_then(stream_token_param) {
            return stream_token::verify(&state.stream_token_secret, token, SystemTime::now())
                .map(Self::Stream)
                .ok_or(ApiError::Unauthorized);
        }
        Err(session_error.map_or(ApiError::Unauthorized, ApiError::from))
    }
}

fn stream_token_param(query: &str) -> Option<&str> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("stream_token="))
}

impl MediaAuth {
    /// The user fetching the media of item `item_id`: the session's, or the stream token's if
    /// the token is for that item. `NotFound` if the user may not see the item.
    pub async fn authorize_item(
        &self,
        state: &AppState,
        item_id: &str,
    ) -> Result<UserRow, ApiError> {
        let user = self.user_if(state, |scope| scope.is_item(item_id)).await?;
        state.get_accessible_item(&user, item_id).await?;
        Ok(user)
    }

    /// [`Self::authorize_item`] for the images of item `item_id`, which an images token also
    /// covers.
    pub async fn authorize_image(
        &self,
        state: &AppState,
        item_id: &str,
    ) -> Result<UserRow, ApiError> {
        let user = self.image_user(state, item_id).await?;
        state.get_accessible_item(&user, item_id).await?;
        Ok(user)
    }

    /// The user fetching an image of `id`, an item or a person: the session's, or the stream
    /// token's if the token is for images or for that id. The caller checks that the user may
    /// see what `id` names.
    pub async fn image_user(&self, state: &AppState, id: &str) -> Result<UserRow, ApiError> {
        self.user_if(state, |scope| *scope == StreamScope::Images || scope.is_item(id))
            .await
    }

    /// The user fetching an image that belongs to no item, such as a plugin's logo: the
    /// session's, or the stream token's if the token is for images.
    pub async fn images_user(&self, state: &AppState) -> Result<UserRow, ApiError> {
        self.user_if(state, |scope| *scope == StreamScope::Images).await
    }

    /// The user watching Live TV channel `channel_id`, which every signed-in user may: the
    /// session's, or the stream token's if the token is for that channel.
    pub async fn authorize_channel(
        &self,
        state: &AppState,
        channel_id: &str,
    ) -> Result<UserRow, ApiError> {
        self.user_if(state, |scope| scope.is_item(channel_id)).await
    }

    /// How long a token minted while serving this request may last: `max`, but for a request
    /// made with a stream token no longer than that token has left, so presenting a token never
    /// renews it.
    pub fn derived_ttl(&self, max: Duration) -> Duration {
        match self {
            Self::Session(_) => max,
            Self::Stream(claims) => claims
                .expires_at
                .duration_since(SystemTime::now())
                .unwrap_or(Duration::ZERO)
                .min(max),
        }
    }

    /// The session's user, or the stream token's if `covers` its scope and the user still exists
    /// and is not disabled.
    async fn user_if(
        &self,
        state: &AppState,
        covers: impl FnOnce(&StreamScope) -> bool,
    ) -> Result<UserRow, ApiError> {
        match self {
            Self::Session(auth) => Ok(auth.user.clone()),
            Self::Stream(claims) if covers(&claims.scope) => state
                .db
                .get_user_by_id(&claims.user_id)
                .await?
                .filter(|user| !user.is_disabled)
                .ok_or(ApiError::Unauthorized),
            Self::Stream(_) => Err(ApiError::Unauthorized),
        }
    }
}
