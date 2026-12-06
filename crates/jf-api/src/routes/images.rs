use std::path::Path as FsPath;
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use http::{header, HeaderMap, StatusCode};
use jf_db::ItemQuery;
use jf_metadata::TvMazeProvider;
use serde::Deserialize;
use tokio_util::io::ReaderStream;

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageQuery {
    tag: Option<String>,
    #[serde(alias = "maxWidth", alias = "fillWidth", alias = "width")]
    max_width: Option<u32>,
    #[serde(alias = "maxHeight", alias = "fillHeight", alias = "height")]
    max_height: Option<u32>,
    quality: Option<u8>,
}

fn if_none_match_matches(req_headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.split(',').any(|candidate| {
        let trimmed = candidate.trim();
        trimmed == "*" || trimmed == etag || trimmed.strip_prefix("W/") == Some(etag)
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/Items/{item_id}/Images/{image_type}",
            get(get_image).delete(crate::routes::metadata::delete_item_image),
        )
        .route(
            "/Items/{item_id}/Images/{image_type}/{image_index}",
            get(get_image_indexed),
        )
}

/// Computes a lightweight metadata fingerprint (`len` + `mtime` nanos) so cache
/// hits and `If-None-Match` checks never need to read multi-MB image files into RAM.
async fn file_meta_tag(path: &FsPath) -> Option<(u64, String)> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key = format!("{len}:{mtime_ns}");
    Some((len, jf_model::stable_tag_hash(&key)))
}

async fn serve_file_streamed(
    path: &FsPath,
    mime: String,
    req_headers: &HeaderMap,
    query_tag: Option<&str>,
) -> Option<Response> {
    let (len, meta_hash) = file_meta_tag(path).await?;
    let etag = format!("\"{meta_hash}\"");
    let cache_control = if query_tag.is_some_and(|t| !t.trim().is_empty()) {
        "public, max-age=31536000, immutable"
    } else {
        "public, no-cache"
    };

    if if_none_match_matches(req_headers, &etag) {
        return Some(
            (
                StatusCode::NOT_MODIFIED,
                [
                    (header::ETAG, etag),
                    (header::CACHE_CONTROL, cache_control.to_string()),
                ],
            )
                .into_response(),
        );
    }

    let file = tokio::fs::File::open(path).await.ok()?;
    let stream = ReaderStream::with_capacity(file, 32 * 1024);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, cache_control)
        .body(Body::from_stream(stream))
        .ok()
}

/// Quantizes requested resize dimensions to bounded buckets to prevent
/// disk/CPU cache exhaustion via thousands of arbitrary width/height permutations.
fn bucket_dimension(v: Option<u32>) -> Option<u32> {
    let raw = v.filter(|&n| n > 0)?;
    const BUCKETS: &[u32] = &[160, 240, 300, 320, 480, 640, 800, 960, 1280, 1920];
    for &b in BUCKETS {
        if raw <= b {
            return Some(b);
        }
    }
    Some(1920)
}

fn bucket_quality(q: Option<u8>) -> u8 {
    match q.unwrap_or(90) {
        0..=75 => 75,
        _ => 90,
    }
}

/// Evicts oldest cached resized images if total cache size exceeds `max_bytes`.
async fn enforce_image_cache_quota(cache_dir: &FsPath, max_bytes: u64) {
    let Ok(mut rd) = tokio::fs::read_dir(cache_dir).await else {
        return;
    };
    let mut entries: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total = 0u64;
    while let Ok(Some(e)) = rd.next_entry().await {
        if let Ok(meta) = e.metadata().await
            && meta.is_file()
        {
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            total = total.saturating_add(len);
            entries.push((e.path(), len, mtime));
        }
    }
    if total <= max_bytes {
        return;
    }
    entries.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, len, _) in entries {
        if total <= max_bytes {
            break;
        }
        if tokio::fs::remove_file(&path).await.is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

async fn serve_file_with_resize_cache(
    state: &AppState,
    norm_id: &str,
    image_type: &str,
    src_path: &FsPath,
    req_headers: &HeaderMap,
    q: &ImageQuery,
) -> Option<Response> {
    let (_, src_meta_hash) = file_meta_tag(src_path).await?;
    let eff_w = bucket_dimension(q.max_width);
    let eff_h = bucket_dimension(q.max_height);
    let has_resize = eff_w.is_some() || eff_h.is_some();
    if has_resize {
        let mw = eff_w.unwrap_or(0);
        let mh = eff_h.unwrap_or(0);
        let qual = bucket_quality(q.quality);
        let cache_dir = state.data_dir.join("cache").join("images");
        let cache_file = cache_dir.join(format!(
            "{norm_id}_{}_{src_meta_hash}_w{mw}_h{mh}_q{qual}.jpg",
            image_type.to_ascii_lowercase()
        ));

        if let Some(resp) =
            serve_file_streamed(&cache_file, "image/jpeg".to_string(), req_headers, q.tag.as_deref())
                .await
        {
            return Some(resp);
        }

        if jf_media::resize_image_jpeg(
            src_path,
            &cache_file,
            eff_w,
            eff_h,
            Some(qual),
        )
        .await
        .is_some()
        {
            enforce_image_cache_quota(&cache_dir, 256 * 1024 * 1024).await;
            if let Some(resp) = serve_file_streamed(
                &cache_file,
                "image/jpeg".to_string(),
                req_headers,
                q.tag.as_deref(),
            )
            .await
            {
                return Some(resp);
            }
        }
    }

    let mime = mime_guess::from_path(src_path)
        .first_or_octet_stream()
        .to_string();
    serve_file_streamed(src_path, mime, req_headers, q.tag.as_deref()).await
}

async fn serve_image(
    state: &AppState,
    item_id: &str,
    image_type: &str,
    req_headers: &HeaderMap,
    q: &ImageQuery,
) -> Result<Response, ApiError> {
    let norm_id = jf_db::normalize_id(item_id);
    if norm_id.is_empty()
        || norm_id.len() > 64
        || !norm_id.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(ApiError::BadRequest("Invalid item ID".to_string()));
    }
    if !matches!(
        image_type.to_ascii_lowercase().as_str(),
        "primary" | "backdrop" | "logo" | "banner" | "thumb" | "art" | "disc" | "box"
    ) {
        return Err(ApiError::BadRequest("Invalid image type".to_string()));
    }

    if let Some(img) = state.db.get_item_image(item_id, image_type).await? {
        let path = FsPath::new(&img.path);
        if let Some(resp) =
            serve_file_with_resize_cache(state, &norm_id, image_type, path, req_headers, q).await
        {
            return Ok(resp);
        }
    }

    // For Series and Season Primary covers, fetch official 2:3 poster artwork (and backfill
    // overview/genres/rating/year) via TVMaze before falling back to video frame thumbnails.
    if image_type.eq_ignore_ascii_case("Primary")
        && let Some(poster_path) = try_fetch_series_or_season_poster(state, &norm_id).await
        && let Some(resp) =
            serve_file_with_resize_cache(state, &norm_id, image_type, &poster_path, req_headers, q)
                .await
    {
        return Ok(resp);
    }

    // Native libav* JPEG thumbnail fallback for Primary / Backdrop images
    if image_type.eq_ignore_ascii_case("Primary") || image_type.eq_ignore_ascii_case("Backdrop") {
        let thumb_path = state.data_dir.join("thumbs").join(format!("{norm_id}.jpg"));
        if !thumb_path.is_file()
            && let Some(video_path) = resolve_video_path_for_thumb(state, &norm_id).await?
        {
            let _ = jf_media::extract_thumbnail_jpeg(FsPath::new(&video_path), &thumb_path).await;
        }
        if thumb_path.is_file()
            && let Some(resp) = serve_file_with_resize_cache(
                state,
                &norm_id,
                image_type,
                &thumb_path,
                req_headers,
                q,
            )
            .await
        {
            return Ok(resp);
        }
    }

    Err(ApiError::NotFound(format!(
        "Image {image_type} for {item_id} not found"
    )))
}

async fn try_fetch_series_or_season_poster(
    state: &AppState,
    norm_id: &str,
) -> Option<std::path::PathBuf> {
    let mut item = state.db.get_item_by_id(norm_id).await.ok()??;
    if item.item_type != "Series" && item.item_type != "Season" {
        return None;
    }

    let poster_dir = state.data_dir.join("posters");
    let poster_path = poster_dir.join(format!("{norm_id}.jpg"));
    if poster_path.is_file() {
        return Some(poster_path);
    }

    let series_name = if item.item_type == "Series" {
        item.name.clone()
    } else {
        item.series_name.clone().unwrap_or_else(|| item.name.clone())
    };

    let provider = TvMazeProvider::new();
    let show = provider.fetch_show(&series_name).await?;

    // Backfill Series metadata if missing
    if item.item_type == "Series" {
        let mut changed = false;
        if item.overview.is_none() && show.overview.is_some() {
            item.overview = show.overview.clone();
            changed = true;
        }
        if item.production_year.is_none() && show.premiered_year.is_some() {
            item.production_year = show.premiered_year;
            changed = true;
        }
        if item.community_rating.is_none() && show.rating.is_some() {
            item.community_rating = show.rating;
            changed = true;
        }
        if item.genres_json == "[]" && !show.genres.is_empty() {
            item.genres_json = serde_json::to_string(&show.genres).unwrap_or_else(|_| "[]".into());
            changed = true;
        }
        if item.studios_json == "[]"
            && let Some(ref st) = show.studio
        {
            item.studios_json = serde_json::to_string(&vec![st]).unwrap_or_else(|_| "[]".into());
            changed = true;
        }
        if item.people_json == "[]" && !show.cast.is_empty() {
            item.people_json = serde_json::to_string(&show.cast).unwrap_or_else(|_| "[]".into());
            changed = true;
        }
        if changed {
            let _ = state.db.upsert_item(&item).await;
        }
    }

    let url = if item.item_type == "Season" {
        item.index_number
            .and_then(|n| show.season_posters.get(&n))
            .or(show.poster_url.as_ref())
    } else {
        show.poster_url.as_ref()
    }?;

    let bytes = provider.download_image(url).await?;
    let _ = tokio::fs::create_dir_all(&poster_dir).await;
    if tokio::fs::write(&poster_path, &bytes).await.is_ok() {
        let _ = state
            .db
            .upsert_item_image(norm_id, "Primary", &poster_path.to_string_lossy())
            .await;
        return Some(poster_path);
    }
    None
}

async fn resolve_video_path_for_thumb(
    state: &AppState,
    item_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let Some(item) = state.db.get_item_by_id(item_id).await? else {
        return Ok(None);
    };
    if item.path.is_some() && matches!(item.item_type.as_str(), "Movie" | "Episode") {
        return Ok(item.path);
    }
    if item.item_type == "Series" {
        let (eps, _) = state
            .db
            .query_items(&ItemQuery {
                series_id: Some(item.id),
                include_item_types: vec!["Episode".to_string()],
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        return Ok(eps.into_iter().next().and_then(|e| e.path));
    }
    if item.item_type == "Season" {
        let (eps, _) = state
            .db
            .query_items(&ItemQuery {
                season_id: Some(item.id),
                include_item_types: vec!["Episode".to_string()],
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        return Ok(eps.into_iter().next().and_then(|e| e.path));
    }
    Ok(None)
}

async fn get_image(
    _auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, image_type)): Path<(String, String)>,
    Query(q): Query<ImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    serve_image(&state, &item_id, &image_type, &headers, &q).await
}

async fn get_image_indexed(
    _auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, image_type, _index)): Path<(String, String, usize)>,
    Query(q): Query<ImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    serve_image(&state, &item_id, &image_type, &headers, &q).await
}
