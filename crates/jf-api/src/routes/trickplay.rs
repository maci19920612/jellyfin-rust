//! Trickplay sheets for clients: `GET /Videos/{itemId}/Trickplay/{width}/tiles.m3u8` (an HLS
//! image playlist) and `GET /Videos/{itemId}/Trickplay/{width}/{index}.jpg` (one sheet), as
//! upstream's `TrickPlayController`. Upstream declares them as `TrickPlay` and matches routes
//! without regard to case, while jellyfin-web asks for `Trickplay`: both are served.
//!
//! Access is checked as for images: the caller's session, or a stream token for images (or for
//! the item), and the item must be visible to the user (library access and parental rating).

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use http::{header, HeaderMap, StatusCode};
use jf_auth::stream_token::{StreamScope, ITEM_TOKEN_TTL};
use jf_db::TrickplayInfoRow;
use serde::Deserialize;
use tokio_util::io::ReaderStream;

use crate::error::ApiError;
use crate::extractors::MediaAuth;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Videos/{item_id}/Trickplay/{width}/{file}", get(trickplay_file))
        .route("/Videos/{item_id}/TrickPlay/{width}/{file}", get(trickplay_file))
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct TrickplayQuery {
    #[serde(default, alias = "MediaSourceId", alias = "mediaSourceId")]
    media_source_id: Option<String>,
}

/// The playlist file name; anything else must be `{index}.jpg`.
const PLAYLIST: &str = "tiles.m3u8";

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/Trickplay/{width}/{file}",
    tag = "Trickplay",
    summary = "Get a trickplay tile image",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("width" = String, Path, description = "Trickplay tile width"),
        ("file" = String, Path, description = "Trickplay tile file, such as 0.jpg"),
        TrickplayQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn trickplay_file(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, width, file)): Path<(String, String, String)>,
    Query(q): Query<TrickplayQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = jf_db::normalize_id(&item_id);
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ApiError::BadRequest("Invalid item ID".to_string()));
    }
    let not_found = || ApiError::NotFound("Trickplay images not found".to_string());
    let width: i64 = width.parse().map_err(|_| not_found())?;
    let index = match file.as_str() {
        PLAYLIST => None,
        other => Some(
            other
                .strip_suffix(".jpg")
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<i64>().ok())
                .ok_or_else(not_found)?,
        ),
    };
    let user = auth.authorize_image(&state, &id).await?;
    // The only media source of an item is the item itself.
    if q.media_source_id.as_deref().is_some_and(|m| jf_db::normalize_id(m) != id) {
        return Err(not_found());
    }
    let row = state.db.get_trickplay_info(&id, width).await?.ok_or_else(not_found)?;
    match index {
        None => {
            // A session gets an images token; a stream token gets one of its own scope, so a
            // token for one item never yields one for every image.
            let scope = match &auth {
                MediaAuth::Session(_) => StreamScope::Images,
                MediaAuth::Stream(claims) => claims.scope.clone(),
            };
            let token = state.mint_stream_token(&user.id, &scope, auth.derived_ttl(ITEM_TOKEN_TTL));
            let playlist = hls_playlist(&row, &id, &token);
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/x-mpegURL")
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(Body::from(playlist))
                .map_err(anyhow::Error::from)?)
        }
        Some(index) => serve_sheet(&state, &row, index, &headers).await,
    }
}

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/TrickPlay/{width}/{file}",
    tag = "Trickplay",
    summary = "Get a trickplay tile image",
    description = "Same as `GET /Videos/{item_id}/Trickplay/{width}/{file}`.",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("width" = String, Path, description = "Trickplay tile width"),
        ("file" = String, Path, description = "Trickplay tile file, such as 0.jpg"),
        TrickplayQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
#[allow(dead_code)]
fn trickplay_file_doc_alias_1() {}


/// Sheets an item's row lists: `thumbnail_count` frames, `tile_width * tile_height` a sheet.
pub fn sheet_count(row: &TrickplayInfoRow) -> i64 {
    let per_sheet = (row.tile_width * row.tile_height).max(1);
    (row.thumbnail_count + per_sheet - 1) / per_sheet
}

/// Upstream's image playlist: one `#EXTINF` per sheet, each lasting its frames' intervals, with
/// the sheet's layout. The sheet URLs carry `stream_token`, a short-lived token for images (or
/// for the item, when that is what the caller came with), never the caller's session token.
pub fn hls_playlist(row: &TrickplayInfoRow, media_source_id: &str, stream_token: &str) -> String {
    let per_sheet = (row.tile_width * row.tile_height).max(1);
    let frame_secs = row.interval_ms as f64 / 1000.0;
    let sheets = sheet_count(row);
    let target = (frame_secs * per_sheet as f64).ceil() as i64;
    let mut out = String::new();
    out.push_str("#EXTM3U\n");
    out.push_str(&format!("#EXT-X-TARGETDURATION:{target}\n"));
    out.push_str("#EXT-X-VERSION:7\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-IMAGES-ONLY\n");
    for i in 0..sheets {
        let frames = if i == sheets - 1 { row.thumbnail_count - i * per_sheet } else { per_sheet };
        out.push_str(&format!("#EXTINF:{},\n", decimal(frame_secs * frames as f64)));
        out.push_str(&format!(
            "#EXT-X-TILES:RESOLUTION={}x{},LAYOUT={}x{},DURATION={}\n",
            row.width,
            row.height,
            row.tile_width,
            row.tile_height,
            decimal(frame_secs)
        ));
        out.push_str(&format!(
            "{i}.jpg?MediaSourceId={media_source_id}&v={}&stream_token={stream_token}\n",
            sheet_version(row)
        ));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

/// A version of a width's sheets, from what `BaseItemDto.Trickplay` lists, so sheets of another
/// layout (after a change of interval or tiles) get other URLs than those a browser cached. The
/// web client makes the same string.
pub fn sheet_version(row: &TrickplayInfoRow) -> String {
    format!(
        "{}-{}x{}-{}-{}",
        row.interval_ms, row.tile_width, row.tile_height, row.thumbnail_count, row.bandwidth
    )
}

/// `value` with at most three decimals and no trailing zeros, as upstream writes them.
fn decimal(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    text.to_string()
}

/// Sheet `index` of the row's width, with an ETag, cached for a day: sheets made again from a
/// replaced file may keep their URL, even with the version the server and the web client add
/// (which tells the layouts apart, not the files).
async fn serve_sheet(
    state: &AppState,
    row: &TrickplayInfoRow,
    index: i64,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let not_found = || ApiError::NotFound("Trickplay image not found".to_string());
    if index < 0 || index >= sheet_count(row) {
        return Err(not_found());
    }
    let path: PathBuf = crate::trickplay::sheet_dir(&state.data_dir, row).join(format!("{index}.jpg"));
    // Sheets next to the video must still be in the media folder, as any media file.
    let path = if row.media_dir.is_some() {
        state.resolve_media_file(&path.to_string_lossy()).map_err(|_| not_found())?
    } else {
        path
    };
    // A regular file only: never a link or anything else put in its place.
    let file = jf_media::open_worker_output(&path).await.map_err(|_| not_found())?;
    let meta = file.metadata().await.map_err(|_| not_found())?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let etag = format!(
        "\"{}\"",
        jf_model::stable_tag_hash(&format!("{}:{}:{}:{modified}", row.item_id, row.width, meta.len()))
    );
    // Frames of someone's video: no shared cache may keep them for others.
    let cache = "private, max-age=86400";
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|c| c.trim() == etag || c.trim() == "*" || c.trim().strip_prefix("W/") == Some(&etag)));
    let builder = Response::builder().header(header::ETAG, &etag).header(header::CACHE_CONTROL, cache);
    let response = if matches {
        builder.status(StatusCode::NOT_MODIFIED).body(Body::empty())
    } else {
        builder
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CONTENT_LENGTH, meta.len().to_string())
            .body(Body::from_stream(ReaderStream::with_capacity(file, 64 * 1024)))
    };
    Ok(response.map_err(anyhow::Error::from)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(count: i64) -> TrickplayInfoRow {
        TrickplayInfoRow {
            item_id: "abc".into(),
            width: 320,
            height: 180,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: count,
            interval_ms: 10_000,
            bandwidth: 1,
            video_width: 1920,
            source_size: 1,
            source_mtime: 1,
            media_dir: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn the_playlist_lists_every_sheet_with_its_frames() {
        let playlist = hls_playlist(&row(132), "abc", "st1.x.y");
        assert_eq!(
            playlist,
            "#EXTM3U\n#EXT-X-TARGETDURATION:1000\n#EXT-X-VERSION:7\n#EXT-X-MEDIA-SEQUENCE:1\n\
             #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-IMAGES-ONLY\n\
             #EXTINF:1000,\n#EXT-X-TILES:RESOLUTION=320x180,LAYOUT=10x10,DURATION=10\n\
             0.jpg?MediaSourceId=abc&v=10000-10x10-132-1&stream_token=st1.x.y\n\
             #EXTINF:320,\n#EXT-X-TILES:RESOLUTION=320x180,LAYOUT=10x10,DURATION=10\n\
             1.jpg?MediaSourceId=abc&v=10000-10x10-132-1&stream_token=st1.x.y\n#EXT-X-ENDLIST\n"
        );
        assert_eq!(sheet_count(&row(100)), 1);
        assert_eq!(sheet_count(&row(101)), 2);
        assert_eq!(decimal(2.5), "2.5");
        assert_eq!(decimal(1.0 / 3.0), "0.333");
    }
}
