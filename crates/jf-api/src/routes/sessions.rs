use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;
use serde::Deserialize;

use crate::dto::{SessionInfoDto, UserItemDataDto};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Sessions", get(list_sessions))
        .route("/Sessions/Playing", post(report_playing_start))
        .route("/Sessions/Playing/Progress", post(report_playing_progress))
        .route("/Sessions/Playing/Stopped", post(report_playing_stopped))
        .route("/Sessions/Capabilities", post(capabilities_noop))
        .route("/Sessions/Capabilities/Full", post(capabilities_noop))
        .route(
            "/UserPlayedItems/{item_id}",
            post(mark_played).delete(mark_unplayed),
        )
        .route(
            "/Users/{user_id}/PlayedItems/{item_id}",
            post(mark_played_user).delete(mark_unplayed_user),
        )
        .route(
            "/UserFavoriteItems/{item_id}",
            post(mark_favorite).delete(unmark_favorite),
        )
        .route(
            "/Users/{user_id}/FavoriteItems/{item_id}",
            post(mark_favorite_user).delete(unmark_favorite_user),
        )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackReportBody {
    #[serde(alias = "itemId")]
    item_id: Option<String>,
    #[serde(default, alias = "positionTicks")]
    position_ticks: i64,
    #[serde(default, alias = "isPaused")]
    is_paused: bool,
    #[serde(default, alias = "playSessionId")]
    play_session_id: Option<String>,
}

async fn list_sessions(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<SessionInfoDto>>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let sessions = state.db.list_sessions().await?;
    let mut dtos = Vec::with_capacity(sessions.len());
    for s in sessions {
        if !auth.user.is_admin && s.user_id != auth.user.id {
            continue;
        }
        if let Some(user) = state.db.get_user_by_id(&s.user_id).await? {
            dtos.push(SessionInfoDto::from_rows(&s, &user, &server_id));
        }
    }
    Ok(Json(dtos))
}

async fn capabilities_noop(_auth: AuthUser) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn report_playing_start(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    state
        .db
        .update_session_playback(
            &auth.session.id,
            body.item_id.as_deref(),
            body.position_ticks,
            body.is_paused,
        )
        .await?;
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn report_playing_progress(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    state
        .db
        .update_session_playback(
            &auth.session.id,
            body.item_id.as_deref(),
            body.position_ticks,
            body.is_paused,
        )
        .await?;
    if let Some(ref item_id) = body.item_id {
        let runtime = state
            .db
            .get_item_by_id(item_id)
            .await?
            .and_then(|i| i.runtime_ticks);
        state
            .db
            .update_playback_position(&auth.user.id, item_id, body.position_ticks, runtime)
            .await?;
    }
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn report_playing_stopped(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    state
        .db
        .update_session_playback(&auth.session.id, None, 0, false)
        .await?;
    if let Some(ref item_id) = body.item_id {
        let runtime = state
            .db
            .get_item_by_id(item_id)
            .await?
            .and_then(|i| i.runtime_ticks);
        state
            .db
            .update_playback_position(&auth.user.id, item_id, body.position_ticks, runtime)
            .await?;
    }
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn mark_played(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let ud = state.db.set_item_played(&auth.user.id, &item_id, true).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

async fn mark_unplayed(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let ud = state.db.set_item_played(&auth.user.id, &item_id, false).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

async fn mark_played_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_played(auth, State(state), Path(item_id)).await
}

async fn mark_unplayed_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_unplayed(auth, State(state), Path(item_id)).await
}

async fn mark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item_id, true)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

async fn unmark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item_id, false)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

async fn mark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_favorite(auth, State(state), Path(item_id)).await
}

async fn unmark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    unmark_favorite(auth, State(state), Path(item_id)).await
}
