use std::path::Path as FsPath;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use http::{header, HeaderMap, StatusCode};
use jf_auth::stream_token::{StreamScope, ITEM_TOKEN_TTL};
use jf_db::UserRow;
use jf_db::new_id;
use jf_media::{
    DEFAULT_AUDIO_BITRATE,
    apply_vtt_position, build_master_playlist_with_codecs, discover_external_subtitles,
    extract_embedded_subtitle_vtt, load_external_subtitle_vtt, resolve_actual_start_secs,
    shift_vtt_timestamps, HlsParams, SessionDenied, SessionRequester, TranscodeError,
};
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use crate::direct_play::{evaluate, source_bitrate, PlaybackRequest, Source};
use crate::dto::{build_media_source, PlaybackInfoResponseDto, StreamTokenDto};
use crate::error::ApiError;
use crate::extractors::{AuthUser, MediaAuth};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/Items/{item_id}/PlaybackInfo",
            get(playback_info).post(playback_info),
        )
        .route("/Items/{item_id}/StreamToken", post(create_stream_token))
        .route("/Videos/{item_id}/stream", get(stream_video))
        .route("/Videos/{item_id}/stream.{container}", get(stream_video_ext))
        .route("/Videos/{item_id}/transcode.mp4", get(transcode_fmp4))
        .route("/Videos/{item_id}/StreamProgress", get(stream_progress))
        .route("/Videos/{item_id}/master.m3u8", get(hls_master_playlist))
        .route(
            "/Videos/{item_id}/hls/{play_session_id}/{filename}",
            get(hls_file),
        )
        .route("/Playback/BitrateTest", get(bitrate_test))
        .route("/Videos/ActiveEncodings", delete(stop_active_encoding))
        .route("/Videos/TranscodeLimits", get(transcode_limits))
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
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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
    /// Where the stream starts. For HLS it makes the stream's time 0 this position, and its playlist
    /// grows as the transcode goes, unless `wholeItem` is set. Without it the playlist lists the
    /// whole item.
    #[serde(alias = "StartTimeTicks")]
    start_time_ticks: Option<i64>,
    /// jellyfin-rust's own: with `startTimeTicks`, an HLS playlist still lists the whole item, on
    /// the item's own times, and only tells the player to start there.
    #[serde(default, alias = "WholeItem")]
    whole_item: bool,
    #[serde(alias = "AudioStreamIndex")]
    audio_stream_index: Option<usize>,
    #[serde(default, alias = "AllowHevc")]
    allow_hevc: bool,
    /// `false` forces the video to be re-encoded rather than copied (the client's retry after a
    /// playback error). Audio is always re-encoded in an HLS transcode, so its flag changes
    /// nothing here but is handed on all the same.
    #[serde(alias = "AllowVideoStreamCopy")]
    allow_video_stream_copy: Option<bool>,
    #[serde(alias = "AllowAudioStreamCopy")]
    allow_audio_stream_copy: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct StopEncodingQuery {
    #[serde(alias = "PlaySessionId")]
    play_session_id: Option<String>,
}

fn transcode_error(e: TranscodeError) -> ApiError {
    match e {
        TranscodeError::Busy(limit) => ApiError::ServiceUnavailable(format!(
            "Transcode limit reached: {limit}. Stop another stream, or ask the admin to raise {}",
            limit.setting()
        )),
        // A 404 makes the player restart with a new play session.
        TranscodeError::JobFailed => ApiError::NotFound(
            "The transcode of this play session failed, start a new one".to_string(),
        ),
        TranscodeError::Denied(denied) => session_denied(denied),
        // Stopped, for example while it waited for its first segment: as for a failed job.
        TranscodeError::SessionNotFound => ApiError::NotFound(
            "The play session was stopped, start a new one".to_string(),
        ),
        TranscodeError::SegmentNotFound | TranscodeError::Superseded => {
            ApiError::NotFound(e.to_string())
        }
        other => ApiError::Internal(anyhow::anyhow!(other)),
    }
}

/// How many seconds of an item an HLS playlist lists from its start, or `None` if the playlist is
/// written as the transcode goes: when the client wants a stream that starts at a position, or
/// nobody knows how long the item is.
fn whole_item_secs(q: &HlsQuery, runtime_ticks: Option<i64>) -> Option<f64> {
    let from_start = q.start_time_ticks.is_none_or(|t| t <= 0);
    runtime_ticks
        .filter(|ticks| *ticks > 0 && (q.whole_item || from_start))
        .map(|ticks| ticks as f64 / 10_000_000.0)
}

/// How long the tokens in an item's HLS playlist last: as long as it takes to watch it, as a
/// player fetches the playlist of a whole item only once.
fn playlist_token_ttl(runtime_ticks: Option<i64>) -> Duration {
    let runtime = Duration::from_secs((runtime_ticks.unwrap_or(0).max(0) / 10_000_000) as u64);
    ITEM_TOKEN_TTL.max(runtime + Duration::from_secs(1_800))
}

/// [`transcode_error`] for a stream `user` asked for. A limit that refused it is logged with the
/// user's name, so the admin can tell who hit which limit.
fn stream_error(user: &UserRow, e: TranscodeError) -> ApiError {
    if let TranscodeError::Busy(limit) = &e {
        tracing::warn!(
            user = %user.name,
            user_id = %user.id,
            limit = limit.setting(),
            max = limit.max,
            "stream refused: {limit}"
        );
    }
    transcode_error(e)
}

/// Another item's play session does not exist for this item; another user's is forbidden.
fn session_denied(denied: SessionDenied) -> ApiError {
    match denied {
        SessionDenied::OtherItem => ApiError::NotFound("Play session not found".to_string()),
        SessionDenied::OtherUser => ApiError::Forbidden,
    }
}

/// The fields `PlaybackRequest::parse` reads, for the OpenAPI description only.
#[derive(utoipa::ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query, rename_all = "PascalCase")]
#[schema(rename_all = "PascalCase")]
#[allow(dead_code)]
struct PlaybackInfoDoc {
    /// The client's device profile (upstream `DeviceProfile`): `DirectPlayProfiles`,
    /// `CodecProfiles` and so on. Body only.
    #[param(ignore)]
    #[schema(value_type = Option<Object>)]
    device_profile: Option<serde_json::Value>,
    enable_direct_play: Option<bool>,
    enable_direct_stream: Option<bool>,
    /// Bits per second.
    max_streaming_bitrate: Option<i64>,
    audio_stream_index: Option<i32>,
    start_time_ticks: Option<i64>,
    allow_video_stream_copy: Option<bool>,
    allow_audio_stream_copy: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/Items/{item_id}/PlaybackInfo",
    tag = "Playback",
    summary = "Get playback info",
    params(
        ("item_id" = String, Path, description = "Item id"),
        PlaybackInfoDoc,
    ),
    request_body(content = Option<PlaybackInfoDoc>, description = "Optional; the same fields \
        as the query, plus `DeviceProfile`. Names are matched case-insensitively, and query \
        parameters win over the body."),
    responses(
        (status = 200, description = "Success", body = PlaybackInfoResponseDto),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn playback_info(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(query): Query<Vec<(String, String)>>,
    body: axum::body::Bytes,
) -> Result<Json<PlaybackInfoResponseDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let request = PlaybackRequest::parse(&body, &query);
    let play_session_id = new_id();

    let mut media_sources = if item.path.is_some() {
        vec![build_media_source(&item, auth.user.is_admin)]
    } else {
        vec![]
    };
    if !media_sources.is_empty() {
        let has_segments = !crate::segments::item_segments(&state, &item).await?.is_empty();
        let streams = item.media_streams();
        let bitrate = source_bitrate(&streams, item.size_bytes, item.runtime_ticks);
        for s in media_sources.iter_mut() {
            s.has_segments = has_segments;
            let source = Source {
                container: item.container.as_deref(),
                is_audio: item.item_type == "Audio",
                streams: &streams,
                bitrate,
                can_transcode: s.supports_transcoding,
            };
            let can = evaluate(&source, &request);
            s.supports_direct_play = can.direct_play;
            s.supports_direct_stream = can.direct_stream;
            if let Some(url) = s.transcoding_url.as_mut() {
                // The player fetches the URL as it is, so it carries a token for this item
                // that lasts the whole item (never the session token).
                let ttl = playlist_token_ttl(item.runtime_ticks);
                let token = item_stream_token(&state, &auth.user.id, item.id.clone(), ttl);
                url.push_str(&format!("&PlaySessionId={play_session_id}&stream_token={token}"));
                if let Some(i) = request.audio_stream_index {
                    url.push_str(&format!("&AudioStreamIndex={i}"));
                }
                if request.allow_video_stream_copy == Some(false) {
                    url.push_str("&allowVideoStreamCopy=false");
                }
                if request.allow_audio_stream_copy == Some(false) {
                    url.push_str("&allowAudioStreamCopy=false");
                }
                // No StartTimeTicks: an HLS playlist starts at 0 and the player seeks itself.
                if let Some(limit) = can.over_bitrate_limit {
                    // The HLS transcode encodes its audio at the default output bitrate,
                    // whatever the source's was.
                    url.push_str(&format!("&VideoBitrate={}", (limit - i64::from(DEFAULT_AUDIO_BITRATE)).max(150_000)));
                }
            }
        }
    }

    Ok(Json(PlaybackInfoResponseDto {
        media_sources,
        play_session_id,
    }))
}

#[utoipa::path(
    post,
    path = "/Items/{item_id}/PlaybackInfo",
    tag = "Playback",
    description = "Same as the GET form.",
    summary = "Get playback info for a device profile",
    params(
        ("item_id" = String, Path, description = "Item id"),
        PlaybackInfoDoc,
    ),
    request_body(content = Option<PlaybackInfoDoc>, description = "Optional; the same fields \
        as the query, plus `DeviceProfile`. Names are matched case-insensitively, and query \
        parameters win over the body."),
    responses(
        (status = 200, description = "Success", body = PlaybackInfoResponseDto),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn playback_info_post() {}

/// Whether an HLS transcode re-encodes the video even if it could copy it: when a bitrate is
/// asked for, or the client says it may not copy (`allowVideoStreamCopy=false`).
fn force_video_transcode(video_bitrate: Option<u32>, allow_video_stream_copy: Option<bool>) -> bool {
    video_bitrate.is_some() || allow_video_stream_copy == Some(false)
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct BitrateTestQuery {
    #[serde(alias = "size", alias = "Size")]
    size: Option<u64>,
}

/// The most bytes a bitrate test sends, as upstream.
const MAX_BITRATE_TEST_BYTES: u64 = 100_000_000;

/// `GET /Playback/BitrateTest?Size=n`: n bytes that do not compress, which jellyfin-web times
/// to pick its maximum streaming bitrate (jellyfin-web takes the larger of that and 140 Mbit/s
/// for a client the server calls in-network). Upstream sends 102400 bytes when no size is asked.
#[utoipa::path(
    get,
    path = "/Playback/BitrateTest",
    tag = "Playback",
    params(
        BitrateTestQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "application/octet-stream"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn bitrate_test(
    _auth: AuthUser,
    Query(q): Query<BitrateTestQuery>,
) -> Result<Response, ApiError> {
    let size = q
        .size
        .or(Some(102_400))
        .filter(|s| (1..=MAX_BITRATE_TEST_BYTES).contains(s))
        .ok_or_else(|| ApiError::BadRequest("Size must be 1 to 100000000".to_string()))?;
    const CHUNK: u64 = 65_536;
    let mut state = new_id().bytes().fold(0x9E37_79B9_7F4A_7C15_u64, |a, b| a.rotate_left(5) ^ u64::from(b));
    let chunks = (0..size.div_ceil(CHUNK)).map(move |i| {
        let len = (size - i * CHUNK).min(CHUNK) as usize;
        let mut buf = Vec::with_capacity(len);
        while buf.len() < len {
            // xorshift64*: cheap noise
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            let word = state.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
            buf.extend_from_slice(&word[..word.len().min(len - buf.len())]);
        }
        Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(buf))
    });
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(tokio_stream::iter(chunks)))
        .map_err(|e| ApiError::Internal(anyhow::anyhow!(e)))?)
}

/// A token for fetching the media of an item, or of a Live TV channel, by URL.
#[utoipa::path(
    post,
    path = "/Items/{item_id}/StreamToken",
    tag = "Playback",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = StreamTokenDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn create_stream_token(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<StreamTokenDto>, ApiError> {
    let id = match state.get_accessible_item(&auth.user, &item_id).await {
        Ok(item) => item.id,
        // Every signed-in user may watch every channel (see `livetv_proxy`).
        Err(ApiError::NotFound(msg)) => match state.db.get_live_tv_channel(&item_id).await? {
            Some(channel) => channel.id,
            None => return Err(ApiError::NotFound(msg)),
        },
        Err(e) => return Err(e),
    };
    Ok(Json(StreamTokenDto {
        stream_token: item_stream_token(&state, &auth.user.id, id, ITEM_TOKEN_TTL),
        expires_in_seconds: ITEM_TOKEN_TTL.as_secs(),
    }))
}

fn item_stream_token(state: &AppState, user_id: &str, item_id: String, ttl: Duration) -> String {
    state.mint_stream_token(user_id, &StreamScope::Item(item_id), ttl)
}

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/transcode.mp4",
    tag = "Playback",
    summary = "Stream a video as fragmented MP4",
    params(
        ("item_id" = String, Path, description = "Item id"),
        HlsQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "video/*"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn transcode_fmp4(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<HlsQuery>,
) -> Result<Response, ApiError> {
    let user = auth.authorize_item(&state, &item_id).await?;
    let item = state.get_accessible_item(&user, &item_id).await?;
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
            &user.id,
            &input_path,
            can_copy_video,
            state.transcode.default_hwaccel(),
            start_secs,
            max_height,
            video_bitrate,
            q.audio_stream_index,
        )
        .await
        .map_err(|e| stream_error(&user, e))?;

    let stream = ReceiverStream::new(rx);
    // With a play session, how far the response has got is kept for the player's loaded bar.
    let body = match q
        .play_session_id
        .as_deref()
        .filter(|id| jf_media::transcode::is_valid_session_id(id))
    {
        Some(session) => {
            let mut tracker = state.stream_progress.track(&user.id, session, &item.id);
            Body::from_stream(stream.map(move |chunk| {
                if let Ok(bytes) = &chunk {
                    tracker.observe(bytes);
                }
                chunk
            }))
        }
        None => Body::from_stream(stream),
    };
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body)
        .unwrap())
}

#[derive(Debug, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct StreamProgressQuery {
    #[serde(alias = "playSessionId", rename = "PlaySessionId")]
    play_session_id: String,
}

/// jellyfin-rust's own: how many seconds of the caller's fMP4 stream of the item in the play
/// session have been sent, on the stream's own timeline (0 where it starts). `SentSeconds` is
/// `null` until the first fragment is out; `404` when the session has no such stream.
#[utoipa::path(
    get,
    path = "/Videos/{item_id}/StreamProgress",
    tag = "Playback",
    params(
        ("item_id" = String, Path, description = "Item id"),
        StreamProgressQuery,
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn stream_progress(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<StreamProgressQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let item_id = jf_db::normalize_id(&item_id);
    match state.stream_progress.sent_secs(&auth.user.id, &q.play_session_id, &item_id) {
        Some(sent) => Ok(Json(serde_json::json!({ "SentSeconds": sent }))),
        None => Err(ApiError::NotFound("No stream for this play session".to_string())),
    }
}

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/master.m3u8",
    tag = "Playback",
    summary = "Get the HLS master playlist",
    params(
        ("item_id" = String, Path, description = "Item id"),
        HlsQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "application/vnd.apple.mpegurl"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn hls_master_playlist(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<HlsQuery>,
) -> Result<Response, ApiError> {
    let user = auth.authorize_item(&state, &item_id).await?;
    let item = state.get_accessible_item(&user, &item_id).await?;
    // Opens nothing: the main.m3u8 request resolves the file when it starts the transcode.
    let _ = item
        .path
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Item has no playable file".to_string()))?;

    let play_session_id = q.play_session_id.unwrap_or_else(new_id);
    if !jf_media::transcode::is_valid_session_id(&play_session_id) {
        return Err(ApiError::BadRequest("Invalid play session ID".to_string()));
    }
    // Players fetch the variant playlist by its URL alone, so it carries a token for this item
    // (never the session token, which would end up in logs and history).
    let ttl = auth.derived_ttl(playlist_token_ttl(item.runtime_ticks));
    let token = item_stream_token(&state, &user.id, item.id.clone(), ttl);
    let mut query_parts = vec![format!("stream_token={token}")];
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
    if q.whole_item {
        query_parts.push("wholeItem=true".to_string());
    }
    if let Some(ai) = q.audio_stream_index {
        query_parts.push(format!("audioStreamIndex={ai}"));
    }
    if q.allow_video_stream_copy == Some(false) {
        query_parts.push("allowVideoStreamCopy=false".to_string());
    }
    if q.allow_audio_stream_copy == Some(false) {
        query_parts.push("allowAudioStreamCopy=false".to_string());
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
    let qs = query_parts.join("&");
    let playlist = base_playlist.replace("/main.m3u8\n", &format!("/main.m3u8?{qs}\n"));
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

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/hls/{play_session_id}/{filename}",
    tag = "Playback",
    summary = "Get an HLS playlist or segment",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("play_session_id" = String, Path, description = "Play session id"),
        ("filename" = String, Path, description = "Playlist or segment file name"),
        HlsQuery,
    ),
    responses(
        (status = 200, description = "The variant playlist (`main.m3u8`) or a media segment", content(("application/vnd.apple.mpegurl"), ("video/mp2t"), ("video/mp4"))),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn hls_file(
    auth: MediaAuth,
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
    let user = auth.authorize_item(&state, &item_id).await?;
    let item = state.get_accessible_item(&user, &item_id).await?;
    // A play session serves one item to one user. Only an admin signed in with a session may
    // use another user's; a stream token never can.
    let who = SessionRequester {
        user_id: &user.id,
        item_id: &item.id,
        any_owner: user.is_admin && matches!(auth, MediaAuth::Session(_)),
    };
    state
        .transcode
        .check_session_access(&play_session_id, &who)
        .await
        .map_err(session_denied)?;
    let input_path = item
        .path
        .ok_or_else(|| ApiError::NotFound("Item has no playable file".to_string()))?;
    let playlist_headers = [
        (
            header::CONTENT_TYPE,
            "application/vnd.apple.mpegurl; charset=utf-8",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
    ];
    // Safari/iOS AVPlayer fetches segments by URL alone, so each carries a fresh token for this
    // item (never the session token).
    let playlist_token = || {
        let ttl = auth.derived_ttl(playlist_token_ttl(item.runtime_ticks));
        item_stream_token(&state, &user.id, item.id.clone(), ttl)
    };

    if filename == "main.m3u8" {
        let input_path = state.resolve_media_file(&input_path)?;
        let params = HlsParams {
            video_bitrate: q.video_bitrate.unwrap_or(4_000_000).clamp(150_000, 40_000_000),
            audio_bitrate: q.audio_bitrate.unwrap_or(DEFAULT_AUDIO_BITRATE).clamp(64_000, 512_000),
            max_width: q.max_width.map(|w| w.clamp(160, 3840)),
            max_height: q.max_height.map(|h| h.clamp(144, 2160)),
            hwaccel: state.transcode.default_hwaccel(),
            segment_seconds: 4,
            start_time_secs: q
                .start_time_ticks
                .map(|t| (t.max(0) as f64) / 10_000_000.0),
            audio_stream_index: q.audio_stream_index,
            force_video_transcode: force_video_transcode(q.video_bitrate, q.allow_video_stream_copy),
        };
        if let Some(duration) = whole_item_secs(&q, item.runtime_ticks) {
            let start = params.start_time_secs.unwrap_or(0.0);
            // The jobs of such a stream are told where to start one by one.
            let params = HlsParams {
                start_time_secs: None,
                ..params.clone()
            };
            let timeline = state
                .transcode
                .open_whole_item(&play_session_id, &who, &input_path, &params, duration, start)
                .await
                .map_err(|e| stream_error(&user, e))?;
            if let Some(timeline) = timeline {
                let token = playlist_token();
                let playlist = timeline.playlist(Some(start), |index| {
                    format!("{}?stream_token={token}", jf_media::transcode::hls_segment_name(index))
                });
                return Ok((StatusCode::OK, playlist_headers, playlist).into_response());
            }
        }
        state
            .transcode
            .ensure_hls_session_for(&play_session_id, &who, &input_path, &params)
            .await
            .map_err(|e| stream_error(&user, e))?;
    }

    // Only segment requests keep a session alive and move the client position its transcode
    // is paced to. A paused player may keep polling the playlist, which must not hold a slot.
    if let Some(index) = jf_media::transcode::hls_segment_index(&filename) {
        if state.transcode.streams_whole_item(&play_session_id).await {
            let input_path = state.resolve_media_file(&input_path)?;
            // The name is made anew from the number: `seg_1.ts` is no other file.
            let made = state
                .transcode
                .whole_item_segment(&play_session_id, &input_path, index)
                .await
                .map_err(|e| stream_error(&user, e))?
                .ok_or_else(|| ApiError::NotFound("Play session not found".to_string()))?;
            return serve_segment(&made, &filename, &headers).await;
        }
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
        let body = sanitize_worker_playlist(&raw, &playlist_token());
        return Ok((StatusCode::OK, playlist_headers, body).into_response());
    }

    serve_segment(&file_path, &filename, &headers).await
}

/// A segment with `Content-Length`, `Accept-Ranges` and `206 Partial Content`, for AVPlayer.
async fn serve_segment(path: &FsPath, filename: &str, headers: &HeaderMap) -> Result<Response, ApiError> {
    let mut resp = jf_media::stream_worker_output(path, headers)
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

/// Rewrites a playlist the media worker wrote for serving: a known set of tags and bare segment
/// file names pass, each segment gets `stream_token`, everything else is dropped. The worker's
/// output is untrusted, so it cannot point a player (and the token) at another location.
fn sanitize_worker_playlist(raw: &str, token: &str) -> String {
    let mut body = String::new();
    for line in raw.lines().map(str::trim) {
        let keep = if let Some(tag) = line.strip_prefix('#') {
            is_allowed_playlist_tag(tag)
        } else if line.ends_with(".ts") && jf_media::transcode::is_valid_hls_filename(line) {
            body.push_str(line);
            body.push_str("?stream_token=");
            body.push_str(token);
            body.push('\n');
            continue;
        } else {
            false
        };
        if keep {
            body.push_str(line);
            body.push('\n');
        } else if !line.is_empty() {
            tracing::debug!("dropped a line of a worker-written HLS playlist");
        }
    }
    body
}

/// The tags (without the leading `#`) an HLS media playlist from the transcoder may contain.
fn is_allowed_playlist_tag(tag: &str) -> bool {
    let digits = |v: &str| !v.is_empty() && v.len() <= 10 && v.bytes().all(|b| b.is_ascii_digit());
    match tag.split_once(':') {
        None => matches!(
            tag,
            "EXTM3U" | "EXT-X-INDEPENDENT-SEGMENTS" | "EXT-X-DISCONTINUITY" | "EXT-X-ENDLIST"
        ),
        Some(("EXT-X-VERSION" | "EXT-X-TARGETDURATION" | "EXT-X-MEDIA-SEQUENCE", v)) => digits(v),
        Some(("EXT-X-PLAYLIST-TYPE", v)) => matches!(v, "EVENT" | "VOD"),
        Some(("EXTINF", v)) => v.strip_suffix(',').is_some_and(|d| {
            let (int, frac) = d.split_once('.').unwrap_or((d, "0"));
            digits(int) && digits(frac)
        }),
        Some(_) => false,
    }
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

#[utoipa::path(
    delete,
    path = "/Videos/ActiveEncodings",
    tag = "Playback",
    summary = "Stop a transcode",
    params(
        StopEncodingQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

/// One kind of stream (transcodes or remuxes) of `GET /Videos/TranscodeLimits`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SlotUsageDto {
    /// The caller's streams of this kind.
    running: usize,
    max_per_user: usize,
    /// The server's limit for all users together.
    max: usize,
    /// Whether a new stream of this kind would get a slot at once.
    can_start: bool,
}

impl From<jf_media::SlotUsage> for SlotUsageDto {
    fn from(u: jf_media::SlotUsage) -> Self {
        Self {
            running: u.running,
            max_per_user: u.max_per_user,
            max: u.max,
            can_start: u.can_start,
        }
    }
}

/// The last stream a limit refused the caller, in the last 10 minutes.
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct RefusalDto {
    /// The limit's setting, such as `max_transcodes_per_user`.
    limit: &'static str,
    /// The limit's value.
    max: usize,
    /// The caller's own limit, rather than the server's.
    per_user: bool,
    seconds_ago: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct TranscodeLimitsDto {
    transcodes: SlotUsageDto,
    remuxes: SlotUsageDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_refusal: Option<RefusalDto>,
}

/// The caller's transcodes and remuxes, the limits on them, and the last stream a limit
/// refused them. A `<video>` element cannot read the `503` of a refused stream, so a player
/// whose stream failed asks here why.
#[utoipa::path(
    get,
    path = "/Videos/TranscodeLimits",
    tag = "Playback",
    responses(
        (status = 200, description = "Success", body = TranscodeLimitsDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn transcode_limits(auth: AuthUser, State(state): State<AppState>) -> Json<TranscodeLimitsDto> {
    let usage = state.transcode.usage(&auth.user.id);
    Json(TranscodeLimitsDto {
        transcodes: usage.transcodes.into(),
        remuxes: usage.remuxes.into(),
        last_refusal: usage.last_refusal.map(|r| RefusalDto {
            limit: r.limit.setting(),
            max: r.limit.max,
            per_user: r.limit.per_user,
            seconds_ago: r.ago.as_secs_f64(),
        }),
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct SubtitleQuery {
    #[serde(alias = "StartTimeTicks", alias = "startPositionTicks", alias = "StartPositionTicks")]
    start_time_ticks: Option<i64>,
    #[serde(alias = "OffsetSeconds")]
    offset_seconds: Option<f64>,
    #[serde(alias = "Position")]
    position: Option<String>,
}

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/{media_source_id}/Subtitles/{index}/Stream.{format}",
    tag = "Subtitles",
    summary = "Get a subtitle stream",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("media_source_id" = String, Path, description = "Media source id"),
        ("index" = i32, Path, description = "Subtitle stream index"),
        ("format" = String, Path, description = "Subtitle format, such as vtt or srt"),
        SubtitleQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "text/*"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn get_subtitle(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, _media_source_id, index, _format)): Path<(String, String, i32, String)>,
    Query(q): Query<SubtitleQuery>,
) -> Result<Response, ApiError> {
    let user = auth.authorize_item(&state, &item_id).await?;
    let item = state.get_accessible_item(&user, &item_id).await?;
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
    auth: &MediaAuth,
    item_id: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let user = auth.authorize_item(state, item_id).await?;
    let item = state.get_accessible_item(&user, item_id).await?;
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

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/stream",
    tag = "Playback",
    summary = "Stream a video",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "video/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn stream_video(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth, &item_id, &headers).await
}

#[utoipa::path(
    get,
    path = "/Videos/{item_id}/stream.{container}",
    tag = "Playback",
    summary = "Stream a video, with the container in the path",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("container" = String, Path, description = "Container extension, such as mp4 or mkv"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "video/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn stream_video_ext(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, _container)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth, &item_id, &headers).await
}

#[utoipa::path(
    get,
    path = "/Audio/{item_id}/stream",
    tag = "Playback",
    summary = "Stream an audio file",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "audio/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn stream_audio(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth, &item_id, &headers).await
}

#[utoipa::path(
    get,
    path = "/Audio/{item_id}/universal",
    tag = "Playback",
    summary = "Stream an audio file (universal)",
    description = "Same as `GET /Audio/{item_id}/stream`.",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "audio/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
#[allow(dead_code)]
fn stream_audio_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/Audio/{item_id}/stream.{container}",
    tag = "Playback",
    summary = "Stream an audio file, with the container in the path",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ("container" = String, Path, description = "Container extension, such as mp4 or mkv"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "audio/*"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn stream_audio_ext(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path((item_id, _container)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    stream_item(&state, &auth, &item_id, &headers).await
}

#[cfg(test)]
mod playlist_tests {
    use super::{
        force_video_transcode, playlist_token_ttl, sanitize_worker_playlist, whole_item_secs,
        Duration, HlsQuery, ITEM_TOKEN_TTL,
    };

    #[test]
    fn a_playlist_lists_the_whole_item_unless_it_starts_at_a_position() {
        let secs = |start_time_ticks, whole_item, runtime| {
            let q = HlsQuery { start_time_ticks, whole_item, ..HlsQuery::default() };
            whole_item_secs(&q, runtime)
        };
        assert_eq!(secs(None, false, Some(600_000_000)), Some(60.0));
        assert_eq!(secs(Some(0), false, Some(600_000_000)), Some(60.0));
        assert_eq!(secs(Some(1), false, Some(600_000_000)), None);
        assert_eq!(secs(Some(1), true, Some(600_000_000)), Some(60.0));
        assert_eq!(secs(None, true, None), None);
        assert_eq!(secs(None, true, Some(0)), None);
    }

    #[test]
    fn a_playlists_tokens_last_as_long_as_the_item() {
        let hours = |h: i64| Some(h * 36_000_000_000);
        assert_eq!(playlist_token_ttl(None), ITEM_TOKEN_TTL);
        assert_eq!(playlist_token_ttl(hours(2)), ITEM_TOKEN_TTL);
        assert_eq!(playlist_token_ttl(hours(10)), Duration::from_secs(10 * 3_600 + 1_800));
    }

    #[test]
    fn stream_copy_flags_and_bitrate_force_a_video_transcode() {
        assert!(!force_video_transcode(None, None));
        assert!(!force_video_transcode(None, Some(true)));
        assert!(force_video_transcode(None, Some(false)));
        assert!(force_video_transcode(Some(2_000_000), None));
    }

    const NORMAL: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n\
        #EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.000000,\nseg_00000.ts\n\
        #EXT-X-DISCONTINUITY\n#EXTINF:3.5,\nseg_00001.ts\n#EXT-X-ENDLIST\n";

    #[test]
    fn a_stopped_play_session_is_not_found() {
        // The player starts over with a new session on a 404, not on a 500.
        let e = super::transcode_error(jf_media::TranscodeError::SessionNotFound);
        assert!(matches!(e, crate::error::ApiError::NotFound(_)), "{e:?}");
    }

    #[test]
    fn a_normal_playlist_only_gains_tokens() {
        let out = sanitize_worker_playlist(NORMAL, "T");
        let expected = NORMAL
            .replace("seg_00000.ts", "seg_00000.ts?stream_token=T")
            .replace("seg_00001.ts", "seg_00001.ts?stream_token=T");
        assert_eq!(out, expected);
    }

    #[test]
    fn foreign_lines_are_dropped() {
        let raw = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://evil.example/k\"\n\
            #EXTINF:4.0,\nhttps://evil.example/x.ts\n#EXTINF:4.0,\n../seg_00000.ts\n\
            #EXTINF:4.0,\n//evil.example/y.ts\n#EXTINF:4.0,\n/abs/z.ts\n\
            #EXT-X-MAP:URI=\"http://evil.example/i\"\n#EXTINF:x,\nseg_00002.ts\n";
        let out = sanitize_worker_playlist(raw, "T");
        assert!(!out.contains("evil"), "{out}");
        assert!(!out.contains(".."), "{out}");
        assert!(!out.contains("/abs"), "{out}");
        assert!(!out.contains("EXT-X-KEY") && !out.contains("EXT-X-MAP"), "{out}");
        assert!(out.contains("seg_00002.ts?stream_token=T"));
    }
}
