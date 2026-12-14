use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{header, HeaderMap, StatusCode};
use jf_auth::stream_token::{StreamScope, IMAGES_TOKEN_TTL};
use jf_db::{ItemQuery, ItemRow, UserRow};
use jf_metadata::{TmdbProvider, TvMazeProvider};
use serde::Deserialize;
use tokio_util::io::ReaderStream;

use crate::dto::StreamTokenDto;
use crate::error::ApiError;
use crate::extractors::{AuthUser, MediaAuth};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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
        .route(
            "/Items/{item_id}/Cast/{person_index}/Image",
            get(get_cast_image),
        )
        .route("/Auth/ImageToken", post(create_image_token))
}

/// A token for fetching any image the user may see by URL.
#[utoipa::path(
    post,
    path = "/Auth/ImageToken",
    tag = "Auth",
    responses(
        (status = 200, description = "Success", body = StreamTokenDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn create_image_token(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Json<StreamTokenDto> {
    let token = state.mint_stream_token(&auth.user.id, &StreamScope::Images, IMAGES_TOKEN_TTL);
    Json(StreamTokenDto {
        stream_token: token,
        expires_in_seconds: IMAGES_TOKEN_TTL.as_secs(),
    })
}

/// Validates that a remote person portrait URL belongs strictly to TMDB or TVMaze image CDNs.
pub fn is_allowed_cast_image_url(url: &str) -> bool {
    url.starts_with("https://image.tmdb.org/") || url.starts_with("https://static.tvmaze.com/")
}

/// Downloads (once) and caches a Cast & Crew portrait under `{data_dir}/people/{hash}.jpg`,
/// returning the local path on disk so it can be resized and served from `'self'`.
pub async fn ensure_cached_person_image(
    state: &AppState,
    url: &str,
) -> Option<(String, std::path::PathBuf)> {
    if !is_allowed_cast_image_url(url) {
        return None;
    }
    let hash = jf_model::stable_tag_hash(url);
    let people_dir = state.data_dir.join("people");
    let person_path = people_dir.join(format!("{hash}.jpg"));
    if person_path.is_file() {
        return Some((hash, person_path));
    }
    let neg_key = format!("person:{hash}");
    if is_negatively_cached(&neg_key) {
        return None;
    }
    let provider = TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());
    let Some(bytes) = provider.download_image(url).await else {
        mark_negatively_cached(neg_key);
        return None;
    };
    let _ = tokio::fs::create_dir_all(&people_dir).await;
    if tokio::fs::write(&person_path, &bytes).await.is_ok() {
        return Some((hash, person_path));
    }
    None
}

/// A person's stored photo (`Primary` only), when the user may see an item they appear in.
async fn serve_person_image(
    state: &AppState,
    user: &UserRow,
    person_id: &str,
    image_type: &str,
    req_headers: &HeaderMap,
    q: &ImageQuery,
    not_found: String,
) -> Result<Response, ApiError> {
    let person = state.db.get_person(person_id).await?;
    let person = crate::routes::persons::visible(state, user, person).await?.ok_or(ApiError::NotFound(not_found))?;
    let path = person
        .primary_image_path
        .filter(|_| image_type.eq_ignore_ascii_case("primary"))
        .ok_or_else(|| ApiError::NotFound("Person has no photo".to_string()))?;
    serve_file_with_resize_cache(state, person_id, "Primary", FsPath::new(&path), ImageOrigin::Trusted, req_headers, q)
        .await
        .ok_or_else(|| ApiError::NotFound("Person photo unavailable".to_string()))
}

#[utoipa::path(
    get,
    path = "/Items/{item_id}/Cast/{person_index}/Image",
    tag = "Images",
    summary = "Get a cast member's image",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("person_index" = usize, Path, description = "Index of the person in the item's cast"),
        ImageQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn get_cast_image(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, person_index)): Path<(String, usize)>,
    headers: HeaderMap,
    Query(q): Query<ImageQuery>,
) -> Result<Response, ApiError> {
    let user = auth.authorize_image(&state, &item_id).await?;
    let item = state.get_accessible_item(&user, &item_id).await?;
    let people: Vec<jf_metadata::TvMazeCastMember> =
        serde_json::from_str(&item.people_json).unwrap_or_default();
    let person = people
        .get(person_index)
        .ok_or_else(|| ApiError::NotFound("Cast member not found".to_string()))?;
    let url = person
        .image_url
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Cast member has no image".to_string()))?;

    let (hash, person_path) = ensure_cached_person_image(&state, url)
        .await
        .ok_or_else(|| ApiError::NotFound("Cast image unavailable".to_string()))?;

    serve_file_with_resize_cache(
        &state,
        &format!("person_{hash}"),
        "Primary",
        &person_path,
        ImageOrigin::Trusted,
        &headers,
        &q,
    )
    .await
    .ok_or_else(|| ApiError::NotFound("Cast image unavailable".to_string()))
}

/// Who wrote an image file the server serves.
#[derive(Clone, Copy)]
enum ImageOrigin {
    /// Library artwork, or a download of the server's own: opened at its canonical path, which
    /// must lie in the media dir or the server's image dirs (see `AppState::resolve_image_file`).
    Trusted,
    /// A thumbnail or resized image a media worker wrote: served only as a regular file (see
    /// `jf_media::open_worker_output`).
    Worker,
}

/// Computes a lightweight metadata fingerprint (`len` + `mtime` nanos) so cache
/// hits and `If-None-Match` checks never need to read multi-MB image files into RAM.
async fn file_meta_tag(path: &FsPath, origin: ImageOrigin) -> Option<(u64, String)> {
    let meta = match origin {
        ImageOrigin::Trusted => tokio::fs::metadata(path).await.ok()?,
        ImageOrigin::Worker => tokio::fs::symlink_metadata(path).await.ok()?,
    };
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
    origin: ImageOrigin,
    mime: String,
    req_headers: &HeaderMap,
    query_tag: Option<&str>,
) -> Option<Response> {
    let (len, meta_hash) = file_meta_tag(path, origin).await?;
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

    let file = match origin {
        ImageOrigin::Trusted => tokio::fs::File::open(path).await.ok()?,
        ImageOrigin::Worker => jf_media::open_worker_output(path).await.ok()?,
    };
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
    src_origin: ImageOrigin,
    req_headers: &HeaderMap,
    q: &ImageQuery,
) -> Option<Response> {
    let src_path = match src_origin {
        ImageOrigin::Trusted => state.resolve_image_file(&src_path.to_string_lossy()).ok()?,
        ImageOrigin::Worker => src_path.to_path_buf(),
    };
    let src_path = src_path.as_path();
    let (_, src_meta_hash) = file_meta_tag(src_path, src_origin).await?;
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

        if let Some(resp) = serve_file_streamed(
            &cache_file,
            ImageOrigin::Worker,
            "image/jpeg".to_string(),
            req_headers,
            q.tag.as_deref(),
        )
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
                ImageOrigin::Worker,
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
    serve_file_streamed(src_path, src_origin, mime, req_headers, q.tag.as_deref()).await
}

async fn serve_image(
    state: &AppState,
    auth: &MediaAuth,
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
    let user = auth.image_user(state, &norm_id).await?;
    let item = match state.get_accessible_item(&user, &norm_id).await {
        Ok(item) => item,
        Err(ApiError::NotFound(msg)) => return serve_person_image(state, &user, &norm_id, image_type, req_headers, q, msg).await,
        Err(e) => return Err(e),
    };

    if let Some(img) = state.db.get_item_image(item_id, image_type).await? {
        let path = FsPath::new(&img.path);
        // A frame grabbed from the video was written by a media worker; only the server's own
        // grab path counts, so any other path keeps the image folder check.
        let grab = crate::screen_grab::grab_path(&state.data_dir, &norm_id);
        let origin = if path == grab.as_path() { ImageOrigin::Worker } else { ImageOrigin::Trusted };
        if let Some(resp) = serve_file_with_resize_cache(
            state,
            &norm_id,
            image_type,
            path,
            origin,
            req_headers,
            q,
        )
        .await
        {
            return Ok(resp);
        }
    }

    // For Movie, Series, and Season Primary / Backdrop artwork, fetch official artwork
    // (and backfill metadata) via TheMovieDb (same primary data source as upstream Jellyfin),
    // with TVMaze fallback for Series / Season before falling back to video frame thumbnails.
    if (image_type.eq_ignore_ascii_case("Primary") || image_type.eq_ignore_ascii_case("Backdrop"))
        && let Some(art_path) = try_fetch_remote_artwork(state, item.clone(), image_type).await
        && let Some(resp) = serve_file_with_resize_cache(
            state,
            &norm_id,
            image_type,
            &art_path,
            ImageOrigin::Trusted,
            req_headers,
            q,
        )
        .await
    {
        return Ok(resp);
    }

    // Native libav* JPEG thumbnail fallback for Primary / Backdrop images
    if image_type.eq_ignore_ascii_case("Primary") || image_type.eq_ignore_ascii_case("Backdrop") {
        let thumb_path = state.data_dir.join("thumbs").join(format!("{norm_id}.jpg"));
        if !thumb_path.is_file()
            && let Some(video_path) = resolve_video_path_for_thumb(state, &item).await?
            && let Ok(video_path) = state.resolve_media_file(&video_path)
        {
            let _ = jf_media::extract_thumbnail_jpeg(&video_path, &thumb_path).await;
        }
        if thumb_path.is_file()
            && let Some(resp) = serve_file_with_resize_cache(
                state,
                &norm_id,
                image_type,
                &thumb_path,
                ImageOrigin::Worker,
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

fn remote_art_negative_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_negatively_cached(key: &str) -> bool {
    let Ok(map) = remote_art_negative_cache().lock() else {
        return false;
    };
    map.get(key)
        .is_some_and(|ts| ts.elapsed() < Duration::from_secs(600))
}

fn mark_negatively_cached(key: String) {
    if let Ok(mut map) = remote_art_negative_cache().lock() {
        if map.len() > 2048 {
            map.retain(|_, ts| ts.elapsed() < Duration::from_secs(600));
        }
        map.insert(key, Instant::now());
    }
}

async fn save_remote_art(
    state: &AppState,
    norm_id: &str,
    image_type: &str,
    bytes: &[u8],
) -> Option<std::path::PathBuf> {
    let subdir = if image_type.eq_ignore_ascii_case("Backdrop") {
        "backdrops"
    } else {
        "posters"
    };
    let dir = state.data_dir.join(subdir);
    let _ = tokio::fs::create_dir_all(&dir).await;
    let out_path = dir.join(format!("{norm_id}.jpg"));
    if tokio::fs::write(&out_path, bytes).await.is_ok() {
        let canonical_type = if image_type.eq_ignore_ascii_case("Backdrop") {
            "Backdrop"
        } else {
            "Primary"
        };
        let _ = state
            .db
            .upsert_item_image(norm_id, canonical_type, &out_path.to_string_lossy())
            .await;
        return Some(out_path);
    }
    None
}

/// Which built-in online providers an item's library uses.
struct BuiltinUse {
    tmdb_images: bool,
    tvmaze_images: bool,
    tmdb_metadata: bool,
    tvmaze_metadata: bool,
}

impl BuiltinUse {
    async fn for_item(state: &AppState, item: &ItemRow) -> Self {
        use crate::providers::{image_sources, metadata_sources, Builtin, Source, SourceId};
        let none = BuiltinUse { tmdb_images: false, tvmaze_images: false, tmdb_metadata: false, tvmaze_metadata: false };
        let Some(kind) = jf_plugin_sdk::ItemKind::parse(&item.item_type) else { return none };
        let Ok(Some(library)) = state.db.get_library(&item.library_id).await else { return none };
        let images = image_sources(state, &library, kind).await;
        let metadata = metadata_sources(state, &library, kind).await;
        let has = |list: &[Source], b: Builtin| list.iter().any(|s| s.id == SourceId::Builtin(b));
        BuiltinUse {
            tmdb_images: has(&images, Builtin::Tmdb),
            tvmaze_images: has(&images, Builtin::TvMaze),
            tmdb_metadata: has(&metadata, Builtin::Tmdb),
            tvmaze_metadata: has(&metadata, Builtin::TvMaze),
        }
    }
}

async fn try_fetch_remote_artwork(
    state: &AppState,
    mut item: ItemRow,
    image_type: &str,
) -> Option<std::path::PathBuf> {
    let norm_id = item.id.clone();
    if !matches!(item.item_type.as_str(), "Movie" | "Series" | "Season") {
        return None;
    }

    let is_backdrop = image_type.eq_ignore_ascii_case("Backdrop");
    let subdir = if is_backdrop { "backdrops" } else { "posters" };
    let cached_path = state.data_dir.join(subdir).join(format!("{norm_id}.jpg"));
    if cached_path.is_file() {
        return Some(cached_path);
    }

    let neg_key = format!("{norm_id}:{subdir}");
    if is_negatively_cached(&neg_key) {
        return None;
    }

    // Only the built-in providers the item's library uses for images are asked, and their
    // details fill empty fields only where the library also uses them for metadata.
    let uses = BuiltinUse::for_item(state, &item).await;
    if !uses.tmdb_images && !uses.tvmaze_images {
        return None;
    }

    // 1. Primary provider: TheMovieDb (same default data source as upstream Jellyfin)
    let tmdb = TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());
    let tmdb_meta = if !uses.tmdb_images {
        None
    } else {
        match item.item_type.as_str() {
            "Movie" => {
                tmdb.fetch_movie_with_hint(&item.name, item.production_year, item.path.as_deref())
                    .await
            }
            "Series" => {
                tmdb.fetch_series_with_hint(&item.name, item.production_year, item.path.as_deref())
                    .await
            }
            "Season" => {
                let series_name = item.series_name.clone().unwrap_or_else(|| item.name.clone());
                // Internal: the series path is only a lookup hint for the metadata provider.
                let series_path = if let Some(ref sid) = item.series_id {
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
                tmdb.fetch_series_with_hint(&series_name, None, series_path.as_deref())
                    .await
            }
            _ => None,
        }
    };

    if let Some(meta) = tmdb_meta {
        if uses.tmdb_metadata && matches!(item.item_type.as_str(), "Movie" | "Series") {
            let mut changed = false;
            if item.overview.is_none() && meta.overview.is_some() {
                item.overview = meta.overview.clone();
                changed = true;
            }
            if item.production_year.is_none() && meta.production_year.is_some() {
                item.production_year = meta.production_year;
                changed = true;
            }
            if item.community_rating.is_none() && meta.rating.is_some() {
                item.community_rating = meta.rating;
                changed = true;
            }
            if item.genres_json == "[]" && !meta.genres.is_empty() {
                item.genres_json =
                    serde_json::to_string(&meta.genres).unwrap_or_else(|_| "[]".into());
                changed = true;
            }
            if item.studios_json == "[]" && !meta.studios.is_empty() {
                item.studios_json =
                    serde_json::to_string(&meta.studios).unwrap_or_else(|_| "[]".into());
                changed = true;
            }
            if item.people_json == "[]" && !meta.cast.is_empty() {
                item.people_json =
                    serde_json::to_string(&meta.cast).unwrap_or_else(|_| "[]".into());
                changed = true;
            }
            if changed {
                let _ = state.db.upsert_item(&item).await;
            }
        }

        let url = if is_backdrop {
            meta.backdrop_url.as_ref().or(meta.poster_url.as_ref())
        } else if item.item_type == "Season" {
            item.index_number
                .and_then(|n| meta.season_posters.get(&n))
                .or(meta.poster_url.as_ref())
        } else {
            meta.poster_url.as_ref()
        };

        if let Some(u) = url
            && let Some(bytes) = tmdb.download_image(u).await
            && let Some(saved) = save_remote_art(state, &norm_id, image_type, &bytes).await
        {
            return Some(saved);
        }
    }

    // 2. Fallback for Series & Season Primary covers: TVMaze
    if uses.tvmaze_images && !is_backdrop && matches!(item.item_type.as_str(), "Series" | "Season") {
        let series_name = if item.item_type == "Series" {
            item.name.clone()
        } else {
            item.series_name.clone().unwrap_or_else(|| item.name.clone())
        };
        let provider = TvMazeProvider::new();
        if let Some(show) = provider.fetch_show(&series_name).await {
            if uses.tvmaze_metadata && item.item_type == "Series" {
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
                    item.genres_json =
                        serde_json::to_string(&show.genres).unwrap_or_else(|_| "[]".into());
                    changed = true;
                }
                if item.studios_json == "[]"
                    && let Some(ref st) = show.studio
                {
                    item.studios_json =
                        serde_json::to_string(&vec![st]).unwrap_or_else(|_| "[]".into());
                    changed = true;
                }
                if item.people_json == "[]" && !show.cast.is_empty() {
                    item.people_json =
                        serde_json::to_string(&show.cast).unwrap_or_else(|_| "[]".into());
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
            };
            if let Some(u) = url
                && let Some(bytes) = provider.download_image(u).await
                && let Some(saved) = save_remote_art(state, &norm_id, image_type, &bytes).await
            {
                return Some(saved);
            }
        }
    }

    mark_negatively_cached(neg_key);
    None
}

async fn resolve_video_path_for_thumb(
    state: &AppState,
    item: &ItemRow,
) -> Result<Option<String>, sqlx::Error> {
    if item.path.is_some() && matches!(item.item_type.as_str(), "Movie" | "Episode") {
        return Ok(item.path.clone());
    }
    if item.item_type == "Series" {
        let (eps, _) = state
            .db
            .query_items(&ItemQuery {
                series_id: Some(item.id.clone()),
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
                season_id: Some(item.id.clone()),
                include_item_types: vec!["Episode".to_string()],
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        return Ok(eps.into_iter().next().and_then(|e| e.path));
    }
    Ok(None)
}

#[utoipa::path(
    get,
    path = "/Items/{item_id}/Images/{image_type}",
    tag = "Images",
    summary = "Get an item image",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("image_type" = String, Path, description = "Image type, such as Primary or Backdrop"),
        ImageQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn get_image(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, image_type)): Path<(String, String)>,
    Query(q): Query<ImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    serve_image(&state, &auth, &item_id, &image_type, &headers, &q).await
}

#[utoipa::path(
    get,
    path = "/Items/{item_id}/Images/{image_type}/{image_index}",
    tag = "Images",
    summary = "Get an item image by index",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("image_type" = String, Path, description = "Image type, such as Primary or Backdrop"),
        ("image_index" = usize, Path, description = "Image index"),
        ImageQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn get_image_indexed(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, image_type, _index)): Path<(String, String, usize)>,
    Query(q): Query<ImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    serve_image(&state, &auth, &item_id, &image_type, &headers, &q).await
}
