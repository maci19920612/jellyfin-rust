use std::path::Path as FsPath;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use http::{header, HeaderMap, StatusCode};
use jf_db::{new_id, UserRow};
use jf_media::{
    apply_vtt_position, build_master_playlist_with_codecs, discover_external_subtitles,
    extract_embedded_subtitle_vtt, load_external_subtitle_vtt, resolve_actual_start_secs,
    shift_vtt_timestamps, HlsParams, TranscodeError,
};
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;

use crate::dto::{build_media_source, PlaybackInfoResponseDto};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/Items/{item_id}/PlaybackInfo",
            get(playback_info).post(playback_info),
        )
        .route("/Videos/{item_id}/stream", get(stream_video))
        .route("/Videos/{item_id}/stream.{container}", get(stream_video_ext))
        .route("/Videos/{item_id}/transcode.mp4", get(transcode_fmp4))
        .route("/Videos/{item_id}/master.m3u8", get(hls_master_playlist))
        .route(
            "/Videos/{item_id}/hls/{play_session_id}/{filename}",
            get(hls_file),
        )
        .route("/Videos/ActiveEncodings", delete(stop_active_encoding))
        .route(
            "/Videos/{item_id}/{media_source_id}/Subtitles/{index}/Stream.{format}",
            get(get_subtitle),
        )
        .route("/Audio/{item_id}/stream", get(stream_audio))
        .route("/Audio/{item_id}/stream.{container}", get(stream_audio_ext))
        .route("/Audio/{item_id}/universal", get(stream_audio))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HlsQuery {
    #[serde(alias = "PlaySessionId")]
    play_session_id: Option<String>,
    #[serde(alias = "VideoBitrate")]
    video_bitrate: Option<u32>,
    #[serde(alias = "AudioBitrate")]
    audio_bitrate: Option<u32>,
    #[serde(alias = "MaxWidth")]
    max_width: Option<u32>,
    #[serde(alias = "MaxHeight")]
    max_height: Option<u32>,
    #[serde(alias = "StartTimeTicks")]
    start_time_ticks: Option<i64>,
    #[serde(alias = "AudioStreamIndex")]
    audio_stream_index: Option<usize>,
    #[serde(default, alias = "AllowHevc")]
    allow_hevc: bool,
    #[serde(alias = "api_key", alias = "ApiKey", alias = "token")]
    api_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopEncodingQuery {
    #[serde(alias = "PlaySessionId")]
    play_session_id: Option<String>,
}

fn transcode_error(e: TranscodeError) -> ApiError {
    match e {
        TranscodeError::Busy => ApiError::ServiceUnavailable(
            "All transcode slots are busy, try again shortly".to_string(),
        ),
        // A 404 makes the player restart with a new play session.
        TranscodeError::JobFailed => ApiError::NotFound(
            "The transcode of this play session failed, start a new one".to_string(),
        ),
        other => ApiError::Internal(anyhow::anyhow!(other)),
    }
}

async fn playback_info(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<PlaybackInfoResponseDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;

    let media_sources = if item.path.is_some() {
        vec![build_media_source(&item, auth.user.is_admin)]
    } else {
        vec![]
    };

    Ok(Json(PlaybackInfoResponseDto {
        media_sources,
        play_session_id: new_id(),
    }))
}

async fn transcode_fmp4(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<HlsQuery>,
) -> Result<Response, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let input_path = item
        .path
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Item has no playable file".to_string()))?;
    let input_path = state.resolve_media_file(input_path)?;

    let can_copy_video = item.media_streams().iter().any(|s| {
        s.stream_type == "Video"
            && match s.codec.as_deref() {
                Some("h264") => true,
                Some("hevc") | Some("h265") => q.allow_hevc,
                _ => false,
            }
    });
    let start_secs = q
        .start_time_ticks
        .map(|t| (t.max(0) as f64) / 10_000_000.0);

    let max_height = q.max_height.map(|h| h.clamp(144, 2160));
    let video_bitrate = q.video_bitrate.map(|b| b.clamp(150_000, 40_000_000));
    let rx = state
        .transcode
        .start_fmp4_stream(
            &auth.user.id,
            &input_path,
            can_copy_video,
            state.transcode.default_hwaccel(),
            start_secs,
            max_height,
            video_bitrate,
            q.audio_stream_index,
        )
        .await
        .map_err(transcode_error)?;

    let stream = ReceiverStream::new(rx);
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from_stream(stream))
        .unwrap())
}

async fn hls_master_playlist(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<HlsQuery>,
) -> Result<Response, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    // Opens nothing: the main.m3u8 request resolves the file when it starts the transcode.
    let _ = item
        .path
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Item has no playable file".to_string()))?;

    let play_session_id = q.play_session_id.unwrap_or_else(new_id);
    if !jf_media::transcode::is_valid_session_id(&play_session_id) {
        return Err(ApiError::BadRequest("Invalid play session ID".to_string()));
    }
    let effective_token = q
        .api_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&auth.session.token);
    let mut query_parts: Vec<String> = Vec::new();
    if !effective_token.is_empty() {
        query_parts.push(format!("api_key={effective_token}"));
    }
    if let Some(vb) = q.video_bitrate {
        query_parts.push(format!("videoBitrate={vb}"));
    }
    if let Some(ab) = q.audio_bitrate {
        query_parts.push(format!("audioBitrate={ab}"));
    }
    if let Some(mw) = q.max_width {
        query_parts.push(format!("maxWidth={mw}"));
    }
    if let Some(mh) = q.max_height {
        query_parts.push(format!("maxHeight={mh}"));
    }
    if let Some(st) = q.start_time_ticks {
        query_parts.push(format!("startTimeTicks={st}"));
    }
    if let Some(ai) = q.audio_stream_index {
        query_parts.push(format!("audioStreamIndex={ai}"));
    }
    let streams = item.media_streams();
    let video_stream = streams.iter().find(|s| s.stream_type == "Video");
    let has_audio = streams.iter().any(|s| s.stream_type == "Audio");
    let src_w = video_stream
        .and_then(|s| s.width)
        .filter(|&w| w > 0)
        .map(|w| w as u32)
        .unwrap_or(1920);
    let src_h = video_stream
        .and_then(|s| s.height)
        .filter(|&h| h > 0)
        .map(|h| h as u32)
        .unwrap_or(1080);
    let out_h = q.max_height.map(|mh| src_h.min(mh)).unwrap_or(src_h);
    let out_w = q
        .max_width
        .map(|mw| src_w.min(mw))
        .unwrap_or_else(|| {
            if out_h < src_h {
                (((src_w as u64 * out_h as u64) / src_h.max(1) as u64) as u32 & !1).max(2)
            } else {
                src_w
            }
        });
    let base_playlist = build_master_playlist_with_codecs(
        &item.id,
        &play_session_id,
        q.video_bitrate.unwrap_or(4_000_000),
        out_w,
        out_h,
        has_audio,
    );
    let playlist = if query_parts.is_empty() {
        base_playlist
    } else {
        let qs = query_parts.join("&");
        base_playlist.replace("/main.m3u8\n", &format!("/main.m3u8?{qs}\n"))
    };
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.apple.mpegurl; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        playlist,
    )
        .into_response())
}

async fn hls_file(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, play_session_id, filename)): Path<(String, String, String)>,
    Query(q): Query<HlsQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !jf_media::transcode::is_valid_session_id(&play_session_id)
        || !jf_media::transcode::is_valid_hls_filename(&filename)
    {
        return Err(ApiError::BadRequest("Invalid HLS session or filename".to_string()));
    }
    if !state
        .transcode
        .is_session_accessible(&play_session_id, &auth.user.id, auth.user.is_admin)
        .await
    {
        return Err(ApiError::Forbidden);
    }
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let input_path = item
        .path
        .ok_or_else(|| ApiError::NotFound("Item has no playable file".to_string()))?;

    if filename == "main.m3u8" {
        let input_path = state.resolve_media_file(&input_path)?;
        let params = HlsParams {
            video_bitrate: q.video_bitrate.unwrap_or(4_000_000).clamp(150_000, 40_000_000),
            audio_bitrate: q.audio_bitrate.unwrap_or(192_000).clamp(64_000, 512_000),
            max_width: q.max_width.map(|w| w.clamp(160, 3840)),
            max_height: q.max_height.map(|h| h.clamp(144, 2160)),
            hwaccel: state.transcode.default_hwaccel(),
            segment_seconds: 4,
            start_time_secs: q
                .start_time_ticks
                .map(|t| (t.max(0) as f64) / 10_000_000.0),
            audio_stream_index: q.audio_stream_index,
            force_video_transcode: q.video_bitrate.is_some(),
        };
        state
            .transcode
            .ensure_hls_session_for_user(
                &play_session_id,
                &auth.user.id,
                &input_path,
                &params,
            )
            .await
            .map_err(transcode_error)?;
    }

    // Only segment requests keep a session alive and move the client position its transcode
    // is paced to. A paused player may keep polling the playlist, which must not hold a slot.
    if let Some(index) = jf_media::transcode::hls_segment_index(&filename) {
        state
            .transcode
            .note_segment_request(&play_session_id, index)
            .await
            .map_err(transcode_error)?;
    }
    let file_path = state
        .transcode
        .session_file_path(&play_session_id, &filename)
        .ok_or_else(|| ApiError::BadRequest("Invalid HLS filename".to_string()))?;

    // The session's media worker wrote these files: see `jf_media::open_worker_output`.
    if filename.ends_with(".m3u8") {
        let raw = read_worker_playlist(&file_path)
            .await
            .map_err(|_| ApiError::NotFound(format!("HLS asset {filename} not found")))?;
        let effective_token = q
            .api_key
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&auth.session.token);
        // Append api_key to segment URIs so Safari/iOS AVPlayer authenticates every .ts request
        let body = if !effective_token.is_empty() {
            raw.lines()
                .map(|line| {
                    let trimmed = line.trim();
                    if trimmed.ends_with(".ts") && !trimmed.starts_with('#') {
                        format!("{trimmed}?api_key={effective_token}")
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"
        } else {
            raw
        };
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header(
                header::CONTENT_TYPE,
                "application/vnd.apple.mpegurl; charset=utf-8",
            )
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(Body::from(body))
            .unwrap());
    }

    // Serve .ts segments with Content-Length, Accept-Ranges, and 206 Partial Content for AVPlayer
    let mut resp = jf_media::stream_worker_output(&file_path, &headers)
        .await
        .map_err(|_| ApiError::NotFound(format!("HLS asset {filename} not found")))?;
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        http::HeaderValue::from_static("*"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        http::HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(resp)
}

async fn read_worker_playlist(path: &FsPath) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut playlist = String::new();
    jf_media::open_worker_output(path)
        .await?
        .read_to_string(&mut playlist)
        .await?;
    Ok(playlist)
}

async fn stop_active_encoding(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<StopEncodingQuery>,
) -> Result<StatusCode, ApiError> {
    if let Some(psid) = q.play_session_id {
        state
            .transcode
            .stop_session_for_user(&psid, &auth.user.id, auth.user.is_admin)
            .await
            .map_err(|_| ApiError::Forbidden)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubtitleQuery {
    #[serde(alias = "StartTimeTicks", alias = "startPositionTicks", alias = "StartPositionTicks")]
    start_time_ticks: Option<i64>,
    #[serde(alias = "OffsetSeconds")]
    offset_seconds: Option<f64>,
    #[serde(alias = "Position")]
    position: Option<String>,
}

async fn get_subtitle(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, _media_source_id, index, _format)): Path<(String, String, i32, String)>,
    Query(q): Query<SubtitleQuery>,
) -> Result<Response, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let path_str = item
        .path
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Item has no media file".to_string()))?;
    let media_path = state.resolve_media_file(path_str)?;

    let embedded_streams = item.media_streams();
    let base_ext_idx = embedded_streams
        .iter()
        .map(|s| s.index)
        .max()
        .map(|m| m + 1)
        .unwrap_or(0);

    let vtt = if index >= base_ext_idx {
        let externals = discover_external_subtitles(&media_path);
        let sub = externals
            .get((index - base_ext_idx) as usize)
            .ok_or_else(|| ApiError::NotFound("Subtitle track not found".to_string()))?;
        let sub_path = state.resolve_media_file(&sub.path.to_string_lossy())?;
        load_external_subtitle_vtt(&sub_path)
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?
    } else {
        extract_embedded_subtitle_vtt(&media_path, index)
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?
    };

    let start_secs = q
        .start_time_ticks
        .map(|t| (t as f64 / 10_000_000.0).max(0.0))
        .unwrap_or(0.0);
    let user_offset = q.offset_seconds.unwrap_or(0.0);
    let base_shift = if start_secs > 0.0 {
        resolve_actual_start_secs(&media_path, start_secs).await
    } else {
        0.0
    };
    // Positive user_offset delays cues (+user_offset => subtract -user_offset)
    let total_shift = base_shift - user_offset;
    let vtt = if total_shift.abs() > 0.001 {
        shift_vtt_timestamps(&vtt, total_shift)
    } else {
        vtt
    };
    let vtt = match q.position.as_deref() {
        Some(pos) if !pos.is_empty() => apply_vtt_position(&vtt, pos),
        _ => vtt,
    };

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        vtt,
    )
        .into_response())
}

async fn stream_item(
    state: &AppState,
    user: &UserRow,
    item_id: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let item = state.get_accessible_item(user, item_id).await?;
    let path_str = item
        .path
        .ok_or_else(|| ApiError::NotFound("Item has no playable media file".to_string()))?;
    let path = state.resolve_media_file(&path_str)?;
    let mut resp = jf_media::stream_file(&path, headers)
        .await
        .map_err(|_| ApiError::NotFound("Media file not found on disk".to_string()))?;
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        http::HeaderValue::from_static("*"),
    );
    Ok(resp)
}

async fn stream_video(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth.user, &item_id, &headers).await
}

async fn stream_video_ext(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, _container)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth.user, &item_id, &headers).await
}

async fn stream_audio(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth.user, &item_id, &headers).await
}

async fn stream_audio_ext(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((item_id, _container)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth.user, &item_id, &headers).await
}
