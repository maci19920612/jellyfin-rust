use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use http::StatusCode;
use jf_metadata::{MusicBrainzProvider, RemoteSearchResult, TmdbProvider};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Items/RemoteSearch/Movie", post(search_movie))
        .route("/Items/RemoteSearch/Series", post(search_series))
        .route("/Items/RemoteSearch/MusicArtist", post(search_artist))
        .route("/Items/RemoteSearch/MusicAlbum", post(search_album))
        .route("/Items/{item_id}/Refresh", post(refresh_item))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RemoteSearchQueryBody {
    #[serde(default, alias = "searchInfo")]
    search_info: SearchInfoBody,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SearchInfoBody {
    #[serde(default, alias = "name")]
    name: String,
    #[serde(alias = "year")]
    year: Option<i32>,
}

async fn search_movie(
    _auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<RemoteSearchQueryBody>,
) -> Result<Json<Vec<RemoteSearchResult>>, ApiError> {
    let Some(ref api_key) = state.tmdb_api_key else {
        return Ok(Json(vec![]));
    };
    let provider = TmdbProvider::new(api_key);
    let results = provider
        .search_movie(&body.search_info.name, body.search_info.year)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?;
    Ok(Json(results))
}

async fn search_series(
    _auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<RemoteSearchQueryBody>,
) -> Result<Json<Vec<RemoteSearchResult>>, ApiError> {
    let Some(ref api_key) = state.tmdb_api_key else {
        return Ok(Json(vec![]));
    };
    let provider = TmdbProvider::new(api_key);
    let results = provider
        .search_series(&body.search_info.name, body.search_info.year)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?;
    Ok(Json(results))
}

async fn search_artist(
    _auth: AuthUser,
    Json(body): Json<RemoteSearchQueryBody>,
) -> Result<Json<Vec<RemoteSearchResult>>, ApiError> {
    let provider = MusicBrainzProvider::new();
    let results = provider
        .search_artist(&body.search_info.name)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?;
    Ok(Json(results))
}

async fn search_album(
    _auth: AuthUser,
    Json(body): Json<RemoteSearchQueryBody>,
) -> Result<Json<Vec<RemoteSearchResult>>, ApiError> {
    let provider = MusicBrainzProvider::new();
    let results = provider
        .search_album(&body.search_info.name)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?;
    Ok(Json(results))
}

async fn refresh_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_item_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.trigger_library_scan();
    Ok(StatusCode::NO_CONTENT)
}
