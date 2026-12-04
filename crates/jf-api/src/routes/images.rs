use std::path::Path as FsPath;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use http::{header, StatusCode};
use jf_db::ItemQuery;

use crate::error::ApiError;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Items/{item_id}/Images/{image_type}", get(get_image))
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

    // Native libav* JPEG thumbnail fallback for Primary / Backdrop images
    if image_type.eq_ignore_ascii_case("Primary") || image_type.eq_ignore_ascii_case("Backdrop") {
        let norm_id = jf_db::normalize_id(item_id);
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
