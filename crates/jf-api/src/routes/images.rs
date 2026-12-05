use std::path::Path as FsPath;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use http::{header, StatusCode};
use jf_db::ItemQuery;
use jf_metadata::TvMazeProvider;

use crate::error::ApiError;
use crate::state::AppState;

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

async fn serve_image(
    state: &AppState,
    item_id: &str,
    image_type: &str,
) -> Result<Response, ApiError> {
    if let Some(img) = state.db.get_item_image(item_id, image_type).await? {
        let path = FsPath::new(&img.path);
        if let Ok(bytes) = tokio::fs::read(path).await {
            let mime = mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string();
            return Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
                ],
                bytes,
            )
                .into_response());
        }
    }

    let norm_id = jf_db::normalize_id(item_id);

    // For Series and Season Primary covers, fetch official 2:3 poster artwork (and backfill
    // overview/genres/rating/year) via TVMaze before falling back to video frame thumbnails.
    if image_type.eq_ignore_ascii_case("Primary")
        && let Some(bytes) = try_fetch_series_or_season_poster(state, &norm_id).await
    {
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/jpeg".to_string()),
                (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
            ],
            bytes,
        )
            .into_response());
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
            && let Ok(bytes) = tokio::fs::read(&thumb_path).await
        {
            return Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "image/jpeg".to_string()),
                    (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
                ],
                bytes,
            )
                .into_response());
        }
    }

    Err(ApiError::NotFound(format!(
        "Image {image_type} for {item_id} not found"
    )))
}

async fn try_fetch_series_or_season_poster(state: &AppState, norm_id: &str) -> Option<Vec<u8>> {
    let mut item = state.db.get_item_by_id(norm_id).await.ok()??;
    if item.item_type != "Series" && item.item_type != "Season" {
        return None;
    }

    let poster_dir = state.data_dir.join("posters");
    let poster_path = poster_dir.join(format!("{norm_id}.jpg"));
    if poster_path.is_file()
        && let Ok(bytes) = tokio::fs::read(&poster_path).await
    {
        return Some(bytes);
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
    }
    Some(bytes)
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
    State(state): State<AppState>,
    Path((item_id, image_type)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    serve_image(&state, &item_id, &image_type).await
}

async fn get_image_indexed(
    State(state): State<AppState>,
    Path((item_id, image_type, _index)): Path<(String, String, usize)>,
) -> Result<Response, ApiError> {
    serve_image(&state, &item_id, &image_type).await
}
