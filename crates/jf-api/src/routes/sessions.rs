use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;
use jf_db::{ItemAccess, ItemRow, UserRow};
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
#[derive(utoipa::ToSchema)]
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

#[utoipa::path(
    get,
    path = "/Sessions",
    tag = "Sessions",
    summary = "List sessions",
    responses(
        (status = 200, description = "Success", body = Vec<SessionInfoDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/Sessions/Capabilities",
    tag = "Sessions",
    summary = "Report client capabilities (ignored)",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn capabilities_noop(_auth: AuthUser) -> StatusCode {
    StatusCode::NO_CONTENT
}

#[utoipa::path(
    post,
    path = "/Sessions/Capabilities/Full",
    tag = "Sessions",
    summary = "Report client capabilities (ignored)",
    description = "Same as `POST /Sessions/Capabilities`.",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn capabilities_noop_doc_alias_1() {}


/// What a playback report's `ItemId` allows us to record. Every case answers 204,
/// so a report doesn't reveal whether a hidden item exists.
enum Reported {
    /// The report has no item id.
    Nothing,
    /// A library item the user may see: record now playing and progress.
    Item(ItemRow),
    /// Not a library item (e.g. a Live TV channel): record now playing only, as before.
    Other(String),
    /// A library item the user may not see: record nothing.
    Hidden,
}

impl Reported {
    /// The id to store as the session's now-playing item.
    fn now_playing_id(&self) -> Option<&str> {
        match self {
            Reported::Item(item) => Some(&item.id),
            Reported::Other(id) => Some(id),
            Reported::Nothing | Reported::Hidden => None,
        }
    }
}

async fn classify_report(
    state: &AppState,
    user: &UserRow,
    item_id: Option<&str>,
) -> Result<Reported, ApiError> {
    let Some(id) = item_id else {
        return Ok(Reported::Nothing);
    };
    let access = ItemAccess::for_user(user);
    if let Some(item) = state.db.get_item_with_access(id, access.as_ref()).await? {
        return Ok(Reported::Item(item));
    }
    // Internal: only tells a hidden item from a non-library id; the row is never returned.
    if access.is_some() && state.db.get_item_by_id(id).await?.is_some() {
        return Ok(Reported::Hidden);
    }
    Ok(Reported::Other(id.to_string()))
}

#[utoipa::path(
    post,
    path = "/Sessions/Playing",
    tag = "Sessions",
    summary = "Report that playback started",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_start(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    let reported = classify_report(&state, &auth.user, body.item_id.as_deref()).await?;
    if !matches!(reported, Reported::Hidden) {
        state
            .db
            .update_session_playback(
                &auth.session.id,
                reported.now_playing_id(),
                body.position_ticks,
                body.is_paused,
            )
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

#[utoipa::path(
    post,
    path = "/Sessions/Playing/Progress",
    tag = "Sessions",
    summary = "Report playback progress",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_progress(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    let reported = classify_report(&state, &auth.user, body.item_id.as_deref()).await?;
    if !matches!(reported, Reported::Hidden) {
        state
            .db
            .update_session_playback(
                &auth.session.id,
                reported.now_playing_id(),
                body.position_ticks,
                body.is_paused,
            )
            .await?;
    }
    if let Reported::Item(item) = reported {
        state
            .db
            .update_playback_position(
                &auth.user.id,
                &item.id,
                body.position_ticks,
                item.runtime_ticks,
            )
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

#[utoipa::path(
    post,
    path = "/Sessions/Playing/Stopped",
    tag = "Sessions",
    summary = "Report that playback stopped",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_stopped(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    let reported = classify_report(&state, &auth.user, body.item_id.as_deref()).await?;
    state
        .db
        .update_session_playback(&auth.session.id, None, 0, false)
        .await?;
    if let Reported::Item(item) = reported {
        state
            .db
            .update_playback_position(
                &auth.user.id,
                &item.id,
                body.position_ticks,
                item.runtime_ticks,
            )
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

#[utoipa::path(
    post,
    path = "/UserPlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item played",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_played(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state.db.set_item_played(&auth.user.id, &item.id, true).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    delete,
    path = "/UserPlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item unplayed",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_unplayed(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state.db.set_item_played(&auth.user.id, &item.id, false).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/PlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item played",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_played_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_played(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    delete,
    path = "/Users/{user_id}/PlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item unplayed",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_unplayed_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_unplayed(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    post,
    path = "/UserFavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item as a favorite",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item.id, true)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    delete,
    path = "/UserFavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Remove an item from favorites",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn unmark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item.id, false)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/FavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item as a favorite",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_favorite(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    delete,
    path = "/Users/{user_id}/FavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Remove an item from favorites",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn unmark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    unmark_favorite(auth, State(state), Path(item_id)).await
}
