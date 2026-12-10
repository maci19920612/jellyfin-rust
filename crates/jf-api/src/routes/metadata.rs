use std::path::Path as FsPath;

use axum::extract::{Path, Query, State};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use http::StatusCode;
use jf_db::ItemQuery;
use jf_metadata::{
    discover_dir_images, discover_file_images, parse_nfo_file, MusicBrainzProvider,
    RemoteSearchResult, TmdbProvider, TvMazeProvider,
};
use jf_model::make_sort_name;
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
    Ok(StatusCode::NO_CONTENT)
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

fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

/// Validates that a remote image URL is HTTP(S) and resolves only to public IPs (SSRF guard),
/// returning `(host, pinned_addr)` so the caller pins the exact validated IP and disables redirects.
async fn validate_public_http_url(raw_url: &str) -> Result<(String, std::net::SocketAddr), ApiError> {
    let uri: http::Uri = raw_url
        .parse()
        .map_err(|_| ApiError::BadRequest("Invalid URL".to_string()))?;
    let scheme = uri.scheme_str().unwrap_or("");
    if !matches!(scheme, "http" | "https") {
        return Err(ApiError::BadRequest("Only http/https URLs are allowed".to_string()));
    }
    let host = uri
        .host()
        .ok_or_else(|| ApiError::BadRequest("URL host is required".to_string()))?
        .to_string();
    let port = uri
        .port_u16()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    let addrs = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| ApiError::BadRequest("Unable to resolve URL host".to_string()))?;
    let mut first_public: Option<std::net::SocketAddr> = None;
    for addr in addrs {
        if is_forbidden_ip(addr.ip()) {
            return Err(ApiError::Forbidden);
        }
        if first_public.is_none() {
            first_public = Some(addr);
        }
    }
    let pinned = first_public
        .ok_or_else(|| ApiError::BadRequest("URL host did not resolve".to_string()))?;
    Ok((host, pinned))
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
    let (host, pinned_addr) = validate_public_http_url(url).await?;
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
    let mut item = state
        .db
        .get_item_by_id(item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;

    // A locked item keeps its metadata and artwork; locked fields keep their values.
    let locks = state.db.get_item_locks(&item.id).await?;
    if locks.is_locked {
        return Ok(());
    }
    let original = item.clone();

    if replace_images {
        clear_cached_visuals(state, &item.id, None).await;
    }

    // Re-read local NFO, local artwork, and native FFmpeg probe if item has a file path
    if let Some(ref path_str) = item.path {
        let path = FsPath::new(path_str);
        if path.is_file() {
            if let Some(nfo) = path
                .with_extension("nfo")
                .exists()
                .then(|| parse_nfo_file(&path.with_extension("nfo")))
                .flatten()
            {
                if full_refresh || item.overview.is_none() {
                    item.overview = nfo.overview.or(item.overview);
                }
                if full_refresh || item.production_year.is_none() {
                    item.production_year = nfo.year.or(item.production_year);
                }
                if full_refresh || item.community_rating.is_none() {
                    item.community_rating = nfo.community_rating.or(item.community_rating);
                }
                if !nfo.genres.is_empty() && (full_refresh || item.genres_json == "[]") {
                    item.genres_json =
                        serde_json::to_string(&nfo.genres).unwrap_or_else(|_| "[]".into());
                }
            }
            if let Some(probe) = jf_media::probe_file(path).await {
                if probe.runtime_ticks.is_some() {
                    item.runtime_ticks = probe.runtime_ticks;
                }
                if !probe.streams.is_empty() {
                    item.media_streams_json =
                        serde_json::to_string(&probe.streams).unwrap_or_else(|_| "[]".into());
                }
                if !probe.chapters.is_empty() {
                    item.chapters_json =
                        serde_json::to_string(&probe.chapters).unwrap_or_else(|_| "[]".into());
                }
            }
            for img in discover_file_images(path) {
                let _ = state
                    .db
                    .upsert_item_image(&item.id, &img.image_type, &img.path.to_string_lossy())
                    .await;
            }
            if let Some(parent) = path.parent()
                && item.item_type == "Movie"
            {
                for img in discover_dir_images(parent) {
                    let _ = state
                        .db
                        .upsert_item_image(&item.id, &img.image_type, &img.path.to_string_lossy())
                        .await;
                }
            }
            let thumb_path = state.data_dir.join("thumbs").join(format!("{}.jpg", item.id));
            if (replace_images || !thumb_path.is_file())
                && matches!(item.item_type.as_str(), "Movie" | "Episode")
            {
                let _ = jf_media::extract_thumbnail_jpeg(path, &thumb_path).await;
            }
        }
    }

    // Online metadata + official artwork refresh via TheMovieDb (matching upstream Jellyfin),
    // with TVMaze fallback for Series & Season.
    let tmdb = TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());

    if item.item_type == "Series" || item.item_type == "Season" {
        let series_name = if item.item_type == "Series" {
            item.name.clone()
        } else {
            item.series_name.clone().unwrap_or_else(|| item.name.clone())
        };
        let series_path = if item.item_type == "Series" {
            item.path.clone()
        } else if let Some(ref sid) = item.series_id {
            // Internal: the series path is only a lookup hint for the metadata provider.
            state
                .db
                .get_item_by_id(sid)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.path)
        } else {
            None
        };
        if let Some(meta) = tmdb
            .fetch_series_with_hint(&series_name, item.production_year, series_path.as_deref())
            .await
        {
            if item.item_type == "Series" {
                if full_refresh && !meta.name.is_empty() {
                    item.name = meta.name.clone();
                    item.sort_name = jf_model::make_sort_name(&item.name);
                }
                if full_refresh || item.overview.is_none() {
                    item.overview = meta.overview.clone().or(item.overview);
                }
                if full_refresh || item.production_year.is_none() {
                    item.production_year = meta.production_year.or(item.production_year);
                }
                if full_refresh || item.community_rating.is_none() {
                    item.community_rating = meta.rating.or(item.community_rating);
                }
                if !meta.genres.is_empty() && (full_refresh || item.genres_json == "[]") {
                    item.genres_json =
                        serde_json::to_string(&meta.genres).unwrap_or_else(|_| "[]".into());
                }
                if !meta.studios.is_empty() && (full_refresh || item.studios_json == "[]") {
                    item.studios_json =
                        serde_json::to_string(&meta.studios).unwrap_or_else(|_| "[]".into());
                }
                if !meta.cast.is_empty() && (full_refresh || item.people_json == "[]") {
                    item.people_json =
                        serde_json::to_string(&meta.cast).unwrap_or_else(|_| "[]".into());
                }
            }
            let poster_url = if item.item_type == "Season" {
                item.index_number
                    .and_then(|n| meta.season_posters.get(&n))
                    .or(meta.poster_url.as_ref())
            } else {
                meta.poster_url.as_ref()
            };
            if let Some(url) = poster_url
                && let Some(bytes) = tmdb.download_image(url).await
            {
                let poster_dir = state.data_dir.join("posters");
                let _ = tokio::fs::create_dir_all(&poster_dir).await;
                let poster_path = poster_dir.join(format!("{}.jpg", item.id));
                if tokio::fs::write(&poster_path, &bytes).await.is_ok() {
                    let _ = state
                        .db
                        .upsert_item_image(&item.id, "Primary", &poster_path.to_string_lossy())
                        .await;
                }
            }
            if let Some(ref url) = meta.backdrop_url
                && let Some(bytes) = tmdb.download_image(url).await
            {
                let backdrop_dir = state.data_dir.join("backdrops");
                let _ = tokio::fs::create_dir_all(&backdrop_dir).await;
                let backdrop_path = backdrop_dir.join(format!("{}.jpg", item.id));
                if tokio::fs::write(&backdrop_path, &bytes).await.is_ok() {
                    let _ = state
                        .db
                        .upsert_item_image(&item.id, "Backdrop", &backdrop_path.to_string_lossy())
                        .await;
                }
            }

            // If refreshing a Series with replace_images, also refresh its child Seasons' posters
            if item.item_type == "Series" && replace_images {
                let (seasons, _) = state
                    .db
                    .query_items(&ItemQuery {
                        series_id: Some(item.id.clone()),
                        include_item_types: vec!["Season".to_string()],
                        ..Default::default()
                    })
                    .await?;
                for sea in seasons {
                    if state.db.get_item_locks(&sea.id).await?.is_locked {
                        continue;
                    }
                    clear_cached_visuals(state, &sea.id, None).await;
                    if let Some(url) = sea
                        .index_number
                        .and_then(|n| meta.season_posters.get(&n))
                        .or(meta.poster_url.as_ref())
                        && let Some(bytes) = tmdb.download_image(url).await
                    {
                        let poster_dir = state.data_dir.join("posters");
                        let _ = tokio::fs::create_dir_all(&poster_dir).await;
                        let poster_path = poster_dir.join(format!("{}.jpg", sea.id));
                        if tokio::fs::write(&poster_path, &bytes).await.is_ok() {
                            let _ = state
                                .db
                                .upsert_item_image(&sea.id, "Primary", &poster_path.to_string_lossy())
                                .await;
                        }
                    }
                }
            }
        } else {
            // Fallback to TVMaze when TMDB has no match
            let provider = TvMazeProvider::new();
            if let Some(show) = provider.fetch_show(&series_name).await {
                if item.item_type == "Series" {
                    if full_refresh || item.overview.is_none() {
                        item.overview = show.overview.clone().or(item.overview);
                    }
                    if full_refresh || item.production_year.is_none() {
                        item.production_year = show.premiered_year.or(item.production_year);
                    }
                    if full_refresh || item.community_rating.is_none() {
                        item.community_rating = show.rating.or(item.community_rating);
                    }
                    if !show.genres.is_empty() && (full_refresh || item.genres_json == "[]") {
                        item.genres_json =
                            serde_json::to_string(&show.genres).unwrap_or_else(|_| "[]".into());
                    }
                    if let Some(ref st) = show.studio
                        && (full_refresh || item.studios_json == "[]")
                    {
                        item.studios_json =
                            serde_json::to_string(&vec![st]).unwrap_or_else(|_| "[]".into());
                    }
                    if !show.cast.is_empty() && (full_refresh || item.people_json == "[]") {
                        item.people_json =
                            serde_json::to_string(&show.cast).unwrap_or_else(|_| "[]".into());
                    }
                }
                let poster_url = if item.item_type == "Season" {
                    item.index_number
                        .and_then(|n| show.season_posters.get(&n))
                        .or(show.poster_url.as_ref())
                } else {
                    show.poster_url.as_ref()
                };
                if let Some(url) = poster_url
                    && let Some(bytes) = provider.download_image(url).await
                {
                    let poster_dir = state.data_dir.join("posters");
                    let _ = tokio::fs::create_dir_all(&poster_dir).await;
                    let poster_path = poster_dir.join(format!("{}.jpg", item.id));
                    if tokio::fs::write(&poster_path, &bytes).await.is_ok() {
                        let _ = state
                            .db
                            .upsert_item_image(&item.id, "Primary", &poster_path.to_string_lossy())
                            .await;
                    }
                }
            }
        }
    }

    if item.item_type == "Movie"
        && let Some(meta) = tmdb
            .fetch_movie_with_hint(&item.name, item.production_year, item.path.as_deref())
            .await
    {
        if full_refresh && !meta.name.is_empty() {
            item.name = meta.name.clone();
            item.sort_name = jf_model::make_sort_name(&item.name);
        }
        if full_refresh || item.overview.is_none() {
            item.overview = meta.overview.clone().or(item.overview);
        }
        if full_refresh || item.production_year.is_none() {
            item.production_year = meta.production_year.or(item.production_year);
        }
        if full_refresh || item.community_rating.is_none() {
            item.community_rating = meta.rating.or(item.community_rating);
        }
        if !meta.genres.is_empty() && (full_refresh || item.genres_json == "[]") {
            item.genres_json =
                serde_json::to_string(&meta.genres).unwrap_or_else(|_| "[]".into());
        }
        if !meta.studios.is_empty() && (full_refresh || item.studios_json == "[]") {
            item.studios_json =
                serde_json::to_string(&meta.studios).unwrap_or_else(|_| "[]".into());
        }
        if !meta.cast.is_empty() && (full_refresh || item.people_json == "[]") {
            item.people_json =
                serde_json::to_string(&meta.cast).unwrap_or_else(|_| "[]".into());
        }
        if let Some(ref url) = meta.poster_url
            && let Some(bytes) = tmdb.download_image(url).await
        {
            let poster_dir = state.data_dir.join("posters");
            let _ = tokio::fs::create_dir_all(&poster_dir).await;
            let poster_path = poster_dir.join(format!("{}.jpg", item.id));
            if tokio::fs::write(&poster_path, &bytes).await.is_ok() {
                let _ = state
                    .db
                    .upsert_item_image(&item.id, "Primary", &poster_path.to_string_lossy())
                    .await;
            }
        }
        if let Some(ref url) = meta.backdrop_url
            && let Some(bytes) = tmdb.download_image(url).await
        {
            let backdrop_dir = state.data_dir.join("backdrops");
            let _ = tokio::fs::create_dir_all(&backdrop_dir).await;
            let backdrop_path = backdrop_dir.join(format!("{}.jpg", item.id));
            if tokio::fs::write(&backdrop_path, &bytes).await.is_ok() {
                let _ = state
                    .db
                    .upsert_item_image(&item.id, "Backdrop", &backdrop_path.to_string_lossy())
                    .await;
            }
        }
    }

    // Pre-cache Cast & Crew portraits on disk so detail pages serve them from 'self'
    if item.people_json != "[]" {
        let people: Vec<jf_metadata::TvMazeCastMember> =
            serde_json::from_str(&item.people_json).unwrap_or_default();
        for p in people.iter().take(12) {
            if let Some(ref url) = p.image_url {
                let _ = crate::routes::images::ensure_cached_person_image(state, url).await;
            }
        }
    }

    locks.restore_locked(&mut item, &original);
    item.date_modified = Utc::now().to_rfc3339();
    state.db.upsert_item(&item).await?;
    Ok(())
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
