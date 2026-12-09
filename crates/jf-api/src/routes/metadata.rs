use std::path::Path as FsPath;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use http::StatusCode;
use jf_db::ItemQuery;
use jf_metadata::{MusicBrainzProvider, RemoteSearchResult, TmdbProvider, TvMazeProvider};
use jf_model::make_sort_name;
use serde::{Deserialize, Serialize};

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
        .route("/Items/{item_id}/MetadataEditor", get(metadata_editor))
        .route(
            "/Items/{item_id}/Images/{image_type}/Url",
            post(set_item_image_url),
        )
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

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshQuery {
    #[serde(alias = "MetadataRefreshMode")]
    metadata_refresh_mode: Option<String>,
    #[serde(default, alias = "ReplaceAllMetadata")]
    replace_all_metadata: bool,
    #[serde(default, alias = "ReplaceAllImages")]
    replace_all_images: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UpdateMetadataBody {
    #[serde(alias = "name")]
    name: Option<String>,
    #[serde(alias = "overview")]
    overview: Option<String>,
    #[serde(alias = "productionYear")]
    production_year: Option<i32>,
    #[serde(alias = "communityRating")]
    community_rating: Option<f64>,
    #[serde(alias = "officialRating")]
    official_rating: Option<String>,
    #[serde(alias = "genres")]
    genres: Option<Vec<String>>,
    #[serde(alias = "lockData")]
    lock_data: Option<bool>,
    #[serde(alias = "lockedFields")]
    locked_fields: Option<Vec<String>>,
    /// Series: the episode order (a plugin's display order id); empty for the default.
    #[serde(alias = "displayOrder")]
    display_order: Option<String>,
    /// Replaces the item's provider ids; empty values are dropped.
    #[serde(alias = "providerIds")]
    provider_ids: Option<std::collections::BTreeMap<String, Option<String>>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SetImageUrlBody {
    #[serde(alias = "url")]
    url: String,
}

async fn search_movie(
    _auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<RemoteSearchQueryBody>,
) -> Result<Json<Vec<RemoteSearchResult>>, ApiError> {
    let provider = TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());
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
    let provider = TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());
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

pub async fn update_item_metadata(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Json(body): Json<UpdateMetadataBody>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    // Admin-only metadata editing: admins see every item.
    let mut item = state
        .db
        .get_item_by_id(&item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;

    if let Some(name) = body.name
        && !name.trim().is_empty()
    {
        item.sort_name = make_sort_name(name.trim());
        item.name = name.trim().to_string();
    }
    if let Some(ov) = body.overview {
        item.overview = if ov.trim().is_empty() { None } else { Some(ov) };
    }
    if let Some(y) = body.production_year {
        item.production_year = if y > 0 { Some(y) } else { None };
    }
    if let Some(r) = body.community_rating {
        item.community_rating = if r > 0.0 { Some(r) } else { None };
    }
    if let Some(or) = body.official_rating {
        item.official_rating = if or.trim().is_empty() { None } else { Some(or) };
    }
    if let Some(genres) = body.genres {
        item.genres_json = serde_json::to_string(&genres).unwrap_or_else(|_| "[]".into());
    }
    if let Some(ids) = body.provider_ids {
        let mut clean = std::collections::BTreeMap::new();
        for (key, value) in ids {
            let key = key.trim().to_owned();
            if key.is_empty() || key.len() > 50 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(ApiError::BadRequest(format!("invalid provider id key {key:?}")));
            }
            if let Some(value) = value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
                if value.len() > 200 {
                    return Err(ApiError::BadRequest(format!("provider id {key} is too long")));
                }
                clean.insert(key, value);
            }
        }
        item.set_provider_ids(&clean);
    }
    let mut order_changed = false;
    if let Some(order) = body.display_order
        && item.item_type == "Series"
    {
        let order = Some(order.trim().to_owned()).filter(|o| !o.is_empty());
        order_changed = order != item.display_order;
        item.display_order = order;
    }
    item.date_modified = Utc::now().to_rfc3339();
    state.db.upsert_item(&item).await?;
    if body.lock_data.is_some() || body.locked_fields.is_some() {
        let mut locks = state.db.get_item_locks(&item.id).await?;
        if let Some(locked) = body.lock_data {
            locks.is_locked = locked;
        }
        if let Some(fields) = body.locked_fields {
            locks.locked_fields = fields;
        }
        state.db.set_item_locks(&item.id, &locks).await?;
    }
    if order_changed {
        refresh_series_children(state.clone(), item.id.clone());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Fully refreshes a series' seasons and episodes in the background (after its episode order
/// changed, their numbers mean other episodes).
fn refresh_series_children(state: AppState, series_id: String) {
    tokio::spawn(async move {
        // Missing-episode placeholders follow the new order too.
        if let Ok(Some(series)) = state.db.get_item_by_id(&series_id).await {
            let language = state.db.get_config("metadata_language").await.ok().flatten().unwrap_or_else(|| "en".into());
            if let Err(e) = crate::missing::refresh_missing(&state, &series, &language).await {
                tracing::warn!(series = %series_id, error = %e, "missing episodes not updated after an episode order change");
            }
        }
        let children = state
            .db
            .query_items(&ItemQuery {
                series_id: Some(series_id.clone()),
                include_item_types: vec!["Season".to_string(), "Episode".to_string()],
                limit: Some(100_000),
                ..Default::default()
            })
            .await;
        let Ok((children, _)) = children else { return };
        let opts = crate::refresh::RefreshOptions { full_refresh: true, replace_images: false };
        for child in children {
            if let Err(e) = crate::refresh::refresh_item(&state, &child.id, opts).await {
                tracing::warn!(item = %child.id, error = %e, "refresh after an episode order change failed");
            }
        }
    });
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct ExternalIdInfo {
    name: String,
    key: String,
    #[serde(rename = "Type")]
    kind: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct DisplayOrderInfo {
    id: String,
    name: String,
    provider: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct MetadataEditorInfo {
    external_id_infos: Vec<ExternalIdInfo>,
    display_orders: Vec<DisplayOrderInfo>,
}

/// What the metadata editor offers for an item: the provider ids it can carry (built-in ones and
/// the active plugins') and, for series, the episode orders the plugins know.
async fn metadata_editor(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<MetadataEditorInfo>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let item = state
        .db
        .get_item_by_id(&item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;
    let builtin: &[(&str, &str)] = match item.item_type.as_str() {
        "Series" => &[("Imdb", "IMDb"), ("Tmdb", "TheMovieDb"), ("TvMaze", "TVMaze")],
        "Movie" | "Person" => &[("Imdb", "IMDb"), ("Tmdb", "TheMovieDb")],
        "Episode" => &[("Imdb", "IMDb")],
        "BoxSet" => &[("Tmdb", "TheMovieDb")],
        _ => &[],
    };
    let mut ids: Vec<ExternalIdInfo> = builtin
        .iter()
        .map(|(key, name)| ExternalIdInfo { name: name.to_string(), key: key.to_string(), kind: item.item_type.clone() })
        .collect();
    let mut orders: Vec<DisplayOrderInfo> = Vec::new();
    let kind = jf_plugin_sdk::ItemKind::parse(&item.item_type);
    for plugin in state.plugins.active().await {
        for decl in &plugin.manifest.provider_ids {
            let applies = decl.kinds.is_empty() || kind.is_some_and(|k| decl.kinds.contains(&k));
            if applies && !ids.iter().any(|i| i.key == decl.key) {
                ids.push(ExternalIdInfo { name: decl.name.clone(), key: decl.key.clone(), kind: item.item_type.clone() });
            }
        }
        if item.item_type == "Series" {
            for order in &plugin.manifest.display_orders {
                if !orders.iter().any(|o| o.id == order.id) {
                    orders.push(DisplayOrderInfo {
                        id: order.id.clone(),
                        name: order.name.clone(),
                        provider: plugin.provider_name.clone(),
                    });
                }
            }
        }
    }
    Ok(Json(MetadataEditorInfo { external_id_infos: ids, display_orders: orders }))
}

fn validate_safe_item_id(raw: &str) -> Result<String, ApiError> {
    let norm = jf_db::normalize_id(raw);
    if norm.is_empty()
        || norm.len() > 64
        || !norm.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(ApiError::BadRequest("Invalid item ID".to_string()));
    }
    Ok(norm)
}

fn validate_image_type(raw: &str) -> Result<&'static str, ApiError> {
    match raw.to_ascii_lowercase().as_str() {
        "primary" => Ok("Primary"),
        "backdrop" => Ok("Backdrop"),
        "logo" => Ok("Logo"),
        "banner" => Ok("Banner"),
        "thumb" => Ok("Thumb"),
        "art" => Ok("Art"),
        "disc" => Ok("Disc"),
        "box" => Ok("Box"),
        _ => Err(ApiError::BadRequest("Invalid image type".to_string())),
    }
}

pub async fn delete_item_image(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, image_type)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let norm = validate_safe_item_id(&item_id)?;
    let safe_type = validate_image_type(&image_type)?;
    clear_cached_visuals(&state, &norm, Some(safe_type)).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_item_image_url(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, image_type)): Path<(String, String)>,
    Json(body): Json<SetImageUrlBody>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let norm = validate_safe_item_id(&item_id)?;
    let safe_type = validate_image_type(&image_type)?;
    let url = body.url.trim();
    let (host, pinned_addr) = crate::net::validate_public_http_url(url).await?;
    let bytes = TvMazeProvider::download_image_pinned(url, &host, pinned_addr)
        .await
        .ok_or_else(|| ApiError::BadRequest("Failed to download image from URL".to_string()))?;

    let poster_dir = state.data_dir.join("posters");
    let _ = tokio::fs::create_dir_all(&poster_dir).await;
    let file_path = poster_dir.join(format!("{norm}_{}.jpg", safe_type.to_ascii_lowercase()));
    tokio::fs::write(&file_path, &bytes)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?;
    state
        .db
        .upsert_item_image(&norm, safe_type, &file_path.to_string_lossy())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn clear_cached_visuals(state: &AppState, norm_id: &str, image_type: Option<&str>) {
    let _ = state.db.delete_item_images(norm_id, image_type).await;
    let _ = tokio::fs::remove_file(state.data_dir.join("posters").join(format!("{norm_id}.jpg"))).await;
    let _ = tokio::fs::remove_file(state.data_dir.join("backdrops").join(format!("{norm_id}.jpg"))).await;
    let _ = tokio::fs::remove_file(state.data_dir.join("thumbs").join(format!("{norm_id}.jpg"))).await;
    if let Some(kind) = image_type {
        let _ = tokio::fs::remove_file(
            state
                .data_dir
                .join("posters")
                .join(format!("{norm_id}_{}.jpg", kind.to_ascii_lowercase())),
        )
        .await;
    }
    // Remove any cached downscaled image variants for this item
    let cache_dir = state.data_dir.join("cache").join("images");
    if let Ok(mut rd) = tokio::fs::read_dir(&cache_dir).await {
        let prefix = format!("{norm_id}_");
        while let Ok(Some(entry)) = rd.next_entry().await {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
}

async fn refresh_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<RefreshQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }

    let full_refresh = q.replace_all_metadata
        || q.metadata_refresh_mode
            .as_deref()
            .map(|m| m.eq_ignore_ascii_case("FullRefresh"))
            .unwrap_or(false);
    let replace_images = q.replace_all_images || full_refresh;

    refresh_item_by_id(&state, &item_id, full_refresh, replace_images).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn refresh_item_by_id(
    state: &AppState,
    item_id: &str,
    full_refresh: bool,
    replace_images: bool,
) -> Result<(), ApiError> {
    // Callers are the admin-only refresh endpoint and the library refresh job.
    let opts = crate::refresh::RefreshOptions { full_refresh, replace_images };
    match crate::refresh::refresh_item(state, item_id, opts).await {
        // A person's id.
        Err(ApiError::NotFound(msg)) => match state.db.get_person(item_id).await? {
            Some(person) => crate::refresh::refresh_person(state, &person.id, opts).await,
            None => Err(ApiError::NotFound(msg)),
        },
        other => other,
    }
}

/// Pre-generates missing first-frame JPEG thumbnails for all Movie and Episode items
/// (either for a single library or across all libraries) so pages load instantly without
/// on-demand extraction latency.
pub async fn pregenerate_missing_thumbnails(state: &AppState, library_id: Option<&str>) -> usize {
    let (items, _) = match state
        .db
        .query_items(&ItemQuery {
            library_id: library_id.map(str::to_string),
            include_item_types: vec!["Movie".to_string(), "Episode".to_string()],
            limit: Some(100_000),
            ..Default::default()
        })
        .await
    {
        Ok(res) => res,
        Err(_) => return 0,
    };

    let thumb_dir = state.data_dir.join("thumbs");
    let _ = tokio::fs::create_dir_all(&thumb_dir).await;
    let mut generated = 0usize;

    for item in items {
        let Some(ref path_str) = item.path else {
            continue;
        };
        let norm_id = jf_db::normalize_id(&item.id);
        let thumb_path = thumb_dir.join(format!("{norm_id}.jpg"));
        if thumb_path.is_file() {
            continue;
        }
        let video_path = FsPath::new(path_str);
        if video_path.is_file() && jf_media::extract_thumbnail_jpeg(video_path, &thumb_path).await {
            generated += 1;
        }
    }

    if generated > 0 {
        tracing::info!(
            generated,
            library_id = ?library_id,
            "pre-generated first-frame video thumbnails"
        );
    }
    generated
}

/// Refreshes metadata, TMDB/TVMaze artwork, cast portraits, and first-frame thumbnails
/// for every item in a library (or across all libraries when `library_id` is `None`).
pub async fn refresh_library_metadata(
    state: &AppState,
    library_id: Option<&str>,
    full_refresh: bool,
    replace_images: bool,
) -> (usize, usize) {
    let (items, _) = match state
        .db
        .query_items(&ItemQuery {
            library_id: library_id.map(str::to_string),
            include_item_types: vec![
                "Series".to_string(),
                "Season".to_string(),
                "Movie".to_string(),
                "Episode".to_string(),
            ],
            limit: Some(100_000),
            ..Default::default()
        })
        .await
    {
        Ok(res) => res,
        Err(_) => return (0, 0),
    };

    let mut refreshed = 0usize;
    let mut failed = 0usize;
    for item in items {
        match refresh_item_by_id(state, &item.id, full_refresh, replace_images).await {
            Ok(()) => refreshed += 1,
            Err(_) => failed += 1,
        }
    }
    (refreshed, failed)
}
