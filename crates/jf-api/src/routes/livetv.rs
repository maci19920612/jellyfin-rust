use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use http::StatusCode;
use jf_db::{
    new_id, EpgProviderRow, LiveTvChannelRow, LiveTvProgramRow, LiveTvRecordingRow,
    LiveTvTimerRow, TunerHostRow,
};
use serde::{Deserialize, Serialize};

use crate::dto::QueryResult;
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/LiveTv/Info", get(live_tv_info))
        .route(
            "/LiveTv/TunerHosts",
            get(list_tuners).post(add_tuner).delete(delete_tuner),
        )
        .route("/LiveTv/ListingProviders", post(add_epg_provider))
        .route("/LiveTv/Channels", get(list_channels))
        .route("/LiveTv/Channels/{channel_id}", get(get_channel))
        .route(
            "/LiveTv/Channels/{channel_id}/stream",
            get(super::livetv_proxy::stream_channel),
        )
        .route("/LiveTv/Programs", get(list_programs).post(list_programs))
        .route("/LiveTv/Timers", get(list_timers).post(create_timer))
        .route("/LiveTv/Timers/{timer_id}", delete(delete_timer))
        .route("/LiveTv/Recordings", get(list_recordings))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct LiveTvInfoDto {
    is_enabled: bool,
    enabled_users: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AddTunerBody {
    #[serde(default = "default_m3u", alias = "type")]
    #[serde(rename = "Type")]
    tuner_type: String,
    #[serde(alias = "url")]
    url: String,
    #[serde(alias = "friendlyName")]
    friendly_name: Option<String>,
}

fn default_m3u() -> String {
    "m3u".to_string()
}

#[derive(Debug, Deserialize)]
struct DeleteTunerQuery {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AddEpgBody {
    #[serde(default = "default_xmltv", alias = "type")]
    #[serde(rename = "Type")]
    provider_type: String,
    #[serde(alias = "path")]
    path: String,
}

fn default_xmltv() -> String {
    "xmltv".to_string()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgramsQuery {
    #[serde(alias = "ChannelIds")]
    channel_ids: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CreateTimerBody {
    #[serde(alias = "channelId")]
    channel_id: String,
    #[serde(alias = "programId")]
    program_id: Option<String>,
    #[serde(alias = "name")]
    name: String,
    #[serde(alias = "startDate")]
    start_date: String,
    #[serde(alias = "endDate")]
    end_date: String,
}

struct PendingChannelMeta {
    name: String,
    channel_number: Option<String>,
    logo_url: Option<String>,
    group_title: Option<String>,
    tvg_id: Option<String>,
}

pub fn parse_m3u_playlist(tuner_host_id: &str, content: &str) -> Vec<LiveTvChannelRow> {
    let mut channels = Vec::new();
    let mut pending_meta: Option<PendingChannelMeta> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (attrs_part, name_part) = rest.rsplit_once(',').unwrap_or((rest, "Unknown Channel"));
            pending_meta = Some(PendingChannelMeta {
                name: name_part.trim().to_string(),
                channel_number: extract_m3u_attr(attrs_part, "tvg-chno"),
                logo_url: extract_m3u_attr(attrs_part, "tvg-logo"),
                group_title: extract_m3u_attr(attrs_part, "group-title"),
                tvg_id: extract_m3u_attr(attrs_part, "tvg-id"),
            });
        } else if !line.starts_with('#') {
            let meta = pending_meta.take().unwrap_or_else(|| PendingChannelMeta {
                name: format!("Channel {}", channels.len() + 1),
                channel_number: None,
                logo_url: None,
                group_title: None,
                tvg_id: None,
            });
            channels.push(LiveTvChannelRow {
                id: new_id(),
                tuner_host_id: tuner_host_id.to_string(),
                name: meta.name,
                channel_number: meta.channel_number,
                stream_url: line.to_string(),
                logo_url: meta.logo_url,
                group_title: meta.group_title,
                tvg_id: meta.tvg_id,
            });
        }
    }
    channels
}

fn extract_m3u_attr(attrs: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let rest = &attrs[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

async fn live_tv_info(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<LiveTvInfoDto>, ApiError> {
    let tuners = state.db.list_tuner_hosts().await?;
    Ok(Json(LiveTvInfoDto {
        is_enabled: !tuners.is_empty(),
        enabled_users: vec![],
    }))
}

async fn list_tuners(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<TunerHostRow>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(state.db.list_tuner_hosts().await?))
}

async fn add_tuner(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<AddTunerBody>,
) -> Result<Json<TunerHostRow>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let trimmed_url = body.url.trim();
    let is_http = trimmed_url.starts_with("http://") || trimmed_url.starts_with("https://");
    let local_m3u = if !is_http {
        Some(state.validate_path_in_media_dir(trimmed_url)?)
    } else {
        None
    };

    let tuner = state
        .db
        .create_tuner_host(&body.tuner_type, trimmed_url, body.friendly_name.as_deref())
        .await?;

    if let Some(p) = local_m3u
        && let Ok(p) = state.resolve_media_file(&p.to_string_lossy())
        && let Ok(content) = tokio::fs::read_to_string(&p).await
    {
        let channels = parse_m3u_playlist(&tuner.id, &content);
        let _ = state.db.replace_channels_for_tuner(&tuner.id, &channels).await;
    }

    Ok(Json(tuner))
}

async fn delete_tuner(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DeleteTunerQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.db.delete_tuner_host(&q.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_epg_provider(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<AddEpgBody>,
) -> Result<Json<EpgProviderRow>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let trimmed_path = body.path.trim();
    if !(trimmed_path.starts_with("http://") || trimmed_path.starts_with("https://")) {
        let _ = state.validate_path_in_media_dir(trimmed_path)?;
    }
    Ok(Json(
        state
            .db
            .create_epg_provider(&body.provider_type, trimmed_path)
            .await?,
    ))
}

/// Only administrators see the real upstream URL (it can embed provider
/// credentials); everyone else gets the proxied path.
fn present_channel(mut ch: LiveTvChannelRow, is_admin: bool) -> LiveTvChannelRow {
    if !is_admin {
        ch.stream_url = format!("/LiveTv/Channels/{}/stream", ch.id);
    }
    ch
}

async fn list_channels(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<LiveTvChannelRow>>, ApiError> {
    let items: Vec<LiveTvChannelRow> = state
        .db
        .list_live_tv_channels()
        .await?
        .into_iter()
        .map(|ch| present_channel(ch, auth.user.is_admin))
        .collect();
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn get_channel(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
) -> Result<Json<LiveTvChannelRow>, ApiError> {
    let ch = state
        .db
        .get_live_tv_channel(&channel_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Channel {channel_id} not found")))?;
    Ok(Json(present_channel(ch, auth.user.is_admin)))
}

async fn list_programs(
    _auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ProgramsQuery>,
) -> Result<Json<QueryResult<LiveTvProgramRow>>, ApiError> {
    let first_ch = q
        .channel_ids
        .as_deref()
        .and_then(|s| s.split(',').next())
        .filter(|s| !s.is_empty());
    let items = state.db.list_live_tv_programs(first_ch).await?;
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn list_timers(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<LiveTvTimerRow>>, ApiError> {
    let mut items = state.db.list_live_tv_timers().await?;
    if !auth.user.is_admin {
        for t in &mut items {
            t.recording_path = None;
        }
    }
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn create_timer(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreateTimerBody>,
) -> Result<Json<LiveTvTimerRow>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let timer = state
        .db
        .create_live_tv_timer(
            &body.channel_id,
            body.program_id.as_deref(),
            &body.name,
            &body.start_date,
            &body.end_date,
        )
        .await?;
    Ok(Json(timer))
}

async fn delete_timer(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(timer_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.db.delete_live_tv_timer(&timer_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_recordings(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<LiveTvRecordingRow>>, ApiError> {
    let mut items = state.db.list_live_tv_recordings().await?;
    if !auth.user.is_admin {
        for r in &mut items {
            r.path = String::new();
        }
    }
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_m3u_channels() {
        let m3u = "#EXTM3U\n#EXTINF:-1 tvg-id=\"news.1\" tvg-chno=\"101\" group-title=\"News\",World News HD\nhttp://streams.example.com/news.m3u8\n";
        let channels = parse_m3u_playlist("tuner1", m3u);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].name, "World News HD");
        assert_eq!(channels[0].channel_number.as_deref(), Some("101"));
    }
}
