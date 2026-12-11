use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use jf_db::{ItemAccess, ItemQuery};
use serde::Deserialize;

use crate::dto::{BaseItemDto, QueryResult};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::missing::virtual_filter;
use crate::routes::items::hydrate_items;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Shows/{series_id}/Seasons", get(get_seasons))
        .route("/Shows/{series_id}/Episodes", get(get_episodes))
        .route("/Shows/NextUp", get(next_up))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpisodesQuery {
    #[serde(alias = "SeasonId")]
    season_id: Option<String>,
    #[serde(alias = "Season")]
    season: Option<i32>,
    #[serde(alias = "StartIndex")]
    start_index: Option<i64>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
    #[serde(alias = "IsMissing")]
    is_missing: Option<bool>,
    #[serde(alias = "LocationTypes")]
    location_types: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeasonsQuery {
    #[serde(alias = "IsMissing")]
    is_missing: Option<bool>,
    #[serde(alias = "LocationTypes")]
    location_types: Option<String>,
}

async fn get_seasons(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(series_id): Path<String>,
    Query(q): Query<SeasonsQuery>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let virtual_items =
        virtual_filter(q.is_missing, q.location_types.as_deref(), auth.user.display_missing_episodes);
    let (rows, total) = state
        .db
        .query_items(&ItemQuery {
            series_id: Some(series_id),
            include_item_types: vec!["Season".to_string()],
            sort_by: Some("IndexNumber".to_string()),
            access: ItemAccess::for_user(&auth.user),
            virtual_items,
            ..Default::default()
        })
        .await?;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn get_episodes(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(series_id): Path<String>,
    Query(q): Query<EpisodesQuery>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let (mut rows, mut total) = state
        .db
        .query_items(&ItemQuery {
            series_id: Some(series_id),
            season_id: q.season_id,
            include_item_types: vec!["Episode".to_string()],
            sort_by: Some("IndexNumber".to_string()),
            start_index: q.start_index.map(|s| s.max(0)),
            limit: q.limit.map(|l| l.clamp(0, 1000)),
            access: ItemAccess::for_user(&auth.user),
            virtual_items: virtual_filter(
                q.is_missing,
                q.location_types.as_deref(),
                auth.user.display_missing_episodes,
            ),
            ..Default::default()
        })
        .await?;

    if let Some(season_num) = q.season {
        rows.retain(|r| r.parent_index_number == Some(season_num));
        total = rows.len() as i64;
    }

    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: q.start_index.unwrap_or(0),
    }))
}

async fn next_up(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let (rows, total) = state
        .db
        .query_items(&ItemQuery {
            include_item_types: vec!["Episode".to_string()],
            is_played: Some(false),
            user_id: Some(auth.user.id.clone()),
            sort_by: Some("DateCreated".to_string()),
            sort_order: Some("Descending".to_string()),
            limit: Some(20),
            access: ItemAccess::for_user(&auth.user),
            ..Default::default()
        })
        .await?;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}
