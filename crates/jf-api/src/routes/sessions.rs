use std::collections::HashMap;
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use jf_db::{ItemAccess, ItemRow, SessionPlayback, SessionRow, UserRow};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

use crate::dto::{BaseItemDto, SessionInfoDto, UserItemDataDto};
use crate::error::ApiError;
use crate::extractors::{extract_client_info, AuthUser};
use crate::state::AppState;
use crate::ws::WatchedSessions;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Sessions", get(list_sessions))
        .route("/Sessions/Playing", post(report_playing_start))
        .route("/Sessions/Playing/Progress", post(report_playing_progress))
        .route("/Sessions/Playing/Stopped", post(report_playing_stopped))
        .route("/Sessions/{session_id}/Playing/{command}", post(send_playstate_command))
        .route("/Sessions/Capabilities", post(report_capabilities))
        .route("/Sessions/Capabilities/Full", post(report_capabilities))
        .route(
            "/UserPlayedItems/{item_id}",
            post(mark_played).delete(mark_unplayed),
        )
        .route(
            "/Users/{user_id}/PlayedItems/{item_id}",
            post(mark_played_user).delete(mark_unplayed_user),
        )
        .route(
            "/UserFavoriteItems/{item_id}",
            post(mark_favorite).delete(unmark_favorite),
        )
        .route(
            "/Users/{user_id}/FavoriteItems/{item_id}",
            post(mark_favorite_user).delete(unmark_favorite_user),
        )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct PlaybackReportBody {
    #[serde(alias = "itemId")]
    item_id: Option<String>,
    #[serde(default, alias = "positionTicks")]
    position_ticks: i64,
    #[serde(default, alias = "isPaused")]
    is_paused: bool,
    #[serde(default, alias = "playSessionId")]
    play_session_id: Option<String>,
    /// The tracks in use, as media stream indexes; a subtitle of -1 is off.
    #[serde(default, alias = "audioStreamIndex", deserialize_with = "number_or_none")]
    audio_stream_index: Option<i64>,
    #[serde(default, alias = "subtitleStreamIndex", deserialize_with = "number_or_none")]
    subtitle_stream_index: Option<i64>,
    #[serde(default, alias = "mediaSourceId", deserialize_with = "text_or_none")]
    media_source_id: Option<String>,
    #[serde(default, alias = "playMethod", deserialize_with = "play_method_or_none")]
    play_method: Option<String>,
}

/// A number, also written as a string; anything else is none, so that an odd detail doesn't cost
/// the whole report.
fn number_or_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(value.as_i64().or_else(|| value.as_str()?.parse().ok()))
}

/// A string; anything else is none, as in [`number_or_none`].
fn text_or_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Value::deserialize(d)?.as_str().map(str::to_string))
}

/// One of upstream's play methods; anything else is none, since a client may fail on it.
fn play_method_or_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let known = ["DirectPlay", "DirectStream", "Transcode"];
    Ok(text_or_none(d)?.filter(|method| known.contains(&method.as_str())))
}

/// How long after its last playback report a session is still taken to play. A player reports
/// every few seconds while it plays, so after this it is gone (upstream's time).
const PLAYING_FOR: Duration = Duration::minutes(5);

/// The same for a paused session: many players report nothing during a pause.
const PAUSED_FOR: Duration = Duration::minutes(15);

/// How long a session that was asked to stop has for its last report. Without one it is gone, and
/// no longer listed as playing: its playback went on elsewhere.
const STOPPING_FOR: Duration = Duration::seconds(5);

/// How long a session whose last WebSocket closed has to come back, on a socket or with a playback
/// report. After that it is taken to be gone: its browser or app ended without a stop report, or
/// it lost its network. Long enough for a client that is still there to be heard from: a player
/// reports every ten seconds while it plays, and both our clients connect again after 2, 4 and 8 s.
const BACK_WITHIN: Duration = Duration::seconds(15);

/// A session that still plays on after it has had a stop command for this long doesn't obey such
/// commands, and is taken to play on for its user.
const OBEYS_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);

/// A progress report of a playback that stopped so short a time ago was sent before the stop and
/// overtaken by it.
const OVERTAKEN_FOR: Duration = Duration::seconds(5);

fn parse_date(date: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(date).ok().map(|d| d.with_timezone(&Utc))
}

/// The id of the item the session plays, and until when that holds if nothing more is heard from
/// it: its last report gets too old, sooner if it was asked to stop since and doesn't answer, or if
/// its last player's socket closed since (`left_at`) and it doesn't come back. A session that never
/// opened a socket, or closed it before its last report, has the longer time.
fn now_playing_id(
    session: &SessionRow,
    left_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<(&str, DateTime<Utc>)> {
    let id = session.now_playing_item_id.as_deref()?;
    let reported = parse_date(session.last_playback_check_in.as_deref()?)?;
    let asked_to_stop = session.stop_requested_at.as_deref().and_then(parse_date);
    let stops = asked_to_stop.filter(|asked| reported < *asked).map(|asked| asked + STOPPING_FOR);
    let leaves = left_at.filter(|left| reported <= *left).map(|left| left + BACK_WITHIN);
    let silent = reported + if session.is_paused { PAUSED_FOR } else { PLAYING_FOR };
    let until = [stops, leaves].into_iter().flatten().fold(silent, DateTime::min);
    (now <= until).then_some((id, until))
}

/// Names the caller's own session among those listed. The device id doesn't tell it: all browsers
/// with the bundled web client have the same.
const OWN_SESSION_HEADER: HeaderName = HeaderName::from_static("x-own-session-id");

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct SessionsQuery {
    /// Only the sessions that take playback commands now.
    #[serde(alias = "ControllableByUserId")]
    controllable_by_user_id: Option<String>,
    /// Only the sessions of this device.
    #[serde(alias = "DeviceId")]
    device_id: Option<String>,
    /// Only the sessions that sent a request in the last so many seconds, if more than 0.
    #[serde(alias = "ActiveWithinSeconds")]
    active_within_seconds: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/Sessions",
    tag = "Sessions",
    summary = "List sessions",
    description = "The user's own sessions, or everyone's for an admin, with the library item each plays.",
    params(SessionsQuery),
    responses(
        (
            status = 200,
            description = "Success",
            body = Vec<SessionInfoDto>,
            headers(("X-Own-Session-Id" = String, description = "The id of the caller's own session")),
        ),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn list_sessions(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SessionsQuery>,
) -> Result<Response, ApiError> {
    let (dtos, _) = sessions_seen_by(&state, &auth.user, &q).await?;
    let mut response = Json(dtos).into_response();
    // An API key's session is named after its app, which may not fit in a header.
    if let Ok(id) = HeaderValue::from_str(&auth.session.id) {
        response.headers_mut().insert(OWN_SESSION_HEADER, id);
    }
    Ok(response)
}

/// The sessions that `viewer` may see, and when that changes by itself, because one of them is no
/// longer taken to play.
async fn sessions_seen_by(
    state: &AppState,
    viewer: &UserRow,
    q: &SessionsQuery,
) -> Result<(Vec<SessionInfoDto>, Option<DateTime<Utc>>), ApiError> {
    let now = Utc::now();
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let sessions = state.db.list_sessions().await?;
    let users: HashMap<String, UserRow> = if viewer.is_admin {
        state.db.list_users().await?.into_iter().map(|u| (u.id.clone(), u)).collect()
    } else {
        HashMap::from([(viewer.id.clone(), viewer.clone())])
    };
    let mut dtos = Vec::with_capacity(sessions.len());
    let mut changes_at: Option<DateTime<Utc>> = None;
    for s in sessions {
        // For who isn't an admin, only their own.
        let Some(user) = users.get(&s.user_id) else {
            continue;
        };
        if q.device_id.as_ref().is_some_and(|id| !id.eq_ignore_ascii_case(&s.device_id)) {
            continue;
        }
        let connected = state.ws_hub.is_connected(&s.id);
        if q.controllable_by_user_id.is_some() && !connected {
            continue;
        }
        if let Some(seconds) = q.active_within_seconds.filter(|s| *s > 0)
            && parse_date(&s.last_activity_date)
                .is_none_or(|active| (now - active).num_seconds() > seconds)
        {
            continue;
        }
        let mut dto = SessionInfoDto::from_rows(&s, user, &server_id);
        dto.supports_media_control = connected;
        dto.supports_remote_control = connected;
        if let Some((item, until)) = now_playing_item(state, viewer, &s, &server_id, now).await? {
            dto = dto.with_now_playing(&s, item);
            changes_at = Some(changes_at.map_or(until, |at| at.min(until)));
        }
        dtos.push(dto);
    }
    Ok((dtos, changes_at))
}

/// How long a list is given to more than one socket. A change to the sessions ends it at once; this
/// is for changes of what they play, such as an item's name.
const WATCHED_KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(1);

/// The sessions for a socket of `session_id` that watches them, as [`list_sessions`] gives them;
/// none once the session is signed out. The sockets of one user share a list.
pub(crate) async fn watched_sessions(
    state: &AppState,
    session_id: &str,
    user: &UserRow,
) -> Result<Option<WatchedSessions>, ApiError> {
    // As it is now: the socket may have been open for days.
    let signed_in = match state.db.get_session_by_id(session_id).await? {
        Some(session) => session.user_id == user.id,
        // The session of an API key isn't stored.
        None => {
            let keys = state.db.list_api_keys().await?;
            keys.iter().any(|key| session_id == jf_auth::api_key_session_id(&key.app_name))
        }
    };
    let viewer = state.db.get_user_by_id(&user.id).await?.filter(|u| signed_in && !u.is_disabled);
    let Some(viewer) = viewer else {
        return Ok(None);
    };
    let mut watched = state.ws_hub.watched.lock().await;
    let version = state.ws_hub.sessions_version(&viewer);
    if let Some(made) = watched.get(&viewer.id)
        && made.version == version
        && made.viewer.is_admin == viewer.is_admin
        && made.made.elapsed() < WATCHED_KEPT_FOR
        && made.until.is_none_or(|until| Utc::now() <= until)
    {
        return Ok(Some(made.clone()));
    }
    let (dtos, until) = sessions_seen_by(state, &viewer, &SessionsQuery::default()).await?;
    let list = serde_json::to_value(dtos).map_err(anyhow::Error::from)?;
    let made = WatchedSessions { viewer, version, made: Instant::now(), until, list };
    watched.retain(|_, w| w.made.elapsed() < WATCHED_KEPT_FOR);
    watched.insert(user.id.clone(), made.clone());
    Ok(Some(made))
}

/// What `session` plays now, if it is a library item that `viewer` may see, and until when, see
/// [`now_playing_id`].
async fn now_playing_item(
    state: &AppState,
    viewer: &UserRow,
    session: &SessionRow,
    server_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<(BaseItemDto, DateTime<Utc>)>, ApiError> {
    let left_at = state.ws_hub.left_at(&session.id, session.uses_socket);
    let Some((id, until)) = now_playing_id(session, left_at, now) else {
        return Ok(None);
    };
    let access = ItemAccess::for_user(viewer);
    let Some(item) = state.db.get_item_with_access(id, access.as_ref()).await? else {
        return Ok(None);
    };
    let images = state.db.get_item_images(&item.id).await?;
    let item = BaseItemDto::from_item(&item, server_id, Some(&images), None, viewer.is_admin);
    Ok(Some((item, until)))
}

/// Upstream's `PlaystateCommand`s.
const PLAYSTATE_COMMANDS: [&str; 9] = [
    "Stop",
    "Pause",
    "Unpause",
    "NextTrack",
    "PreviousTrack",
    "Seek",
    "Rewind",
    "FastForward",
    "PlayPause",
];

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct PlaystateQuery {
    /// Where to seek to, for `Seek`.
    #[serde(alias = "SeekPositionTicks")]
    seek_position_ticks: Option<i64>,
    /// For a `Stop`: the caller continues the playback on its own device. The session is told so.
    #[serde(default, alias = "TakenOver")]
    taken_over: bool,
}

#[utoipa::path(
    post,
    path = "/Sessions/{session_id}/Playing/{command}",
    tag = "Sessions",
    summary = "Send a playback command to a session",
    description = "Sends a `Playstate` message to the WebSockets of the session's players, which are those that didn't begin with `SessionsStart`. A session without one doesn't get it, but for a `Stop`: that is sent when it connects, unless it has reported a stop or a new playback by then. With `takenOver=true` a `Stop` tells the session who took its playback over, as `TakenOverBy` with the caller's `DeviceName`, `Client` and `DeviceId`. A user may command their own sessions, an admin every session; any other is not found. Success doesn't mean that the session obeyed: its next playback report shows that.",
    params(
        ("session_id" = String, Path, description = "Session id"),
        ("command" = String, Path, description = "Stop, Pause, Unpause, NextTrack, PreviousTrack, Seek, Rewind, FastForward or PlayPause"),
        PlaystateQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Unknown command"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn send_playstate_command(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((session_id, command)): Path<(String, String)>,
    Query(q): Query<PlaystateQuery>,
) -> Result<StatusCode, ApiError> {
    let Some(command) = PLAYSTATE_COMMANDS.into_iter().find(|c| c.eq_ignore_ascii_case(&command))
    else {
        return Err(ApiError::BadRequest("Unknown playback command".to_string()));
    };
    let session = state
        .db
        .get_session_by_id(&session_id)
        .await?
        // The same answer as for no session, so nobody can probe for other users' sessions.
        .filter(|s| auth.user.is_admin || s.user_id == auth.user.id)
        .ok_or_else(|| ApiError::NotFound("Session not found".to_string()))?;
    let mut data = json!({ "Command": command, "ControllingUserId": auth.user.id });
    if let Some(ticks) = q.seek_position_ticks {
        data["SeekPositionTicks"] = json!(ticks);
    }
    if command == "Stop" {
        // Who it is comes from their session alone, so that nobody can pass for another device.
        let taken_over_by = q.taken_over.then(|| {
            json!({
                "DeviceName": auth.session.device_name,
                "Client": auth.session.client,
                "DeviceId": auth.session.device_id,
            })
        });
        let stored = taken_over_by.as_ref().map(Value::to_string);
        let _not_during_a_report = state.playback_reports.lock().await;
        state.db.request_session_stop(&session.id, stored.as_deref()).await?;
        if let Some(by) = taken_over_by {
            data["TakenOverBy"] = by;
        }
        state.ws_hub.sessions_changed(&session.user_id);
    }
    state.ws_hub.send_playstate(&session.id, data);
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Sessions/Capabilities",
    tag = "Sessions",
    summary = "Report client capabilities",
    description = "The capabilities themselves are ignored. If the `Authorization: MediaBrowser ...` header names another `Device` than the caller signed in with, the session gets that name.",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn report_capabilities(
    auth: AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let name = extract_client_info(&headers, None).device;
    if !name.is_empty() && name != auth.session.device_name {
        state.db.rename_session_device(&auth.session.id, &name).await?;
        state.ws_hub.sessions_changed(&auth.user.id);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Sessions/Capabilities/Full",
    tag = "Sessions",
    summary = "Report client capabilities (in full)",
    description = "Same as `POST /Sessions/Capabilities`.",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn report_capabilities_doc_alias_1() {}


/// What a playback report's `ItemId` allows us to record. Every case answers 204,
/// so a report doesn't reveal whether a hidden item exists.
enum Reported {
    /// The report has no item id.
    Nothing,
    /// A library item the user may see: record now playing and progress.
    Item(ItemRow),
    /// Not a library item (e.g. a Live TV channel): record now playing only, as before.
    Other(String),
    /// A library item the user may not see: record nothing.
    Hidden,
}

impl Reported {
    /// The id to store as the session's now-playing item.
    fn now_playing_id(&self) -> Option<&str> {
        match self {
            Reported::Item(item) => Some(&item.id),
            Reported::Other(id) => Some(id),
            Reported::Nothing | Reported::Hidden => None,
        }
    }
}

async fn classify_report(
    state: &AppState,
    user: &UserRow,
    item_id: Option<&str>,
) -> Result<Reported, ApiError> {
    let Some(id) = item_id else {
        return Ok(Reported::Nothing);
    };
    let access = ItemAccess::for_user(user);
    if let Some(item) = state.db.get_item_with_access(id, access.as_ref()).await? {
        return Ok(Reported::Item(item));
    }
    // Internal: only tells a hidden item from a non-library id; the row is never returned.
    if access.is_some() && state.db.get_item_by_id(id).await?.is_some() {
        return Ok(Reported::Hidden);
    }
    Ok(Reported::Other(id.to_string()))
}

#[derive(Clone, Copy, PartialEq)]
enum ReportKind {
    Start,
    Progress,
    Stopped,
}

/// Records a playback report: what the session plays, and the user's position of the item.
///
/// The position is the latest playback's. One that started earlier, on another device, sets it
/// only by playing on, and is the latest from then: when it is paused or stops after the later one
/// set the position, it says nothing new (it was left paused there, or gave the playback away). A
/// session that was asked to stop and hasn't yet (its network was away) doesn't set it by playing
/// on either, unless it doesn't obey such commands: it never had a WebSocket, or it has had the
/// command for a while and plays on all the same. A session's playback is that of the item it
/// reported last: a report of another item counts as a new playback.
async fn record_report(
    state: &AppState,
    auth: &AuthUser,
    body: &PlaybackReportBody,
    kind: ReportKind,
) -> Result<(), ApiError> {
    let reported = classify_report(state, &auth.user, body.item_id.as_deref()).await?;
    if matches!(reported, Reported::Hidden) && kind != ReportKind::Stopped {
        return Ok(());
    }
    let _one_at_a_time = state.playback_reports.lock().await;
    let now = Utc::now();
    // As the report before this one left it. An API key's session is not stored.
    let session = state
        .db
        .get_session_by_id(&auth.session.id)
        .await?
        .unwrap_or_else(|| auth.session.clone());

    let id = reported.now_playing_id();
    // How long ago the session's playback stopped, if it did.
    let stopped_ago = match session.now_playing_item_id {
        Some(_) => None,
        None => session.last_playback_check_in.as_deref().and_then(parse_date).map(|at| now - at),
    };
    // A report long after the stop is of a new playback, whose start got lost.
    let continues = kind != ReportKind::Start
        && id.is_some()
        && session.playback_item_id.as_deref() == id
        && stopped_ago.is_none_or(|ago| ago < PLAYING_FOR);
    if kind == ReportKind::Progress
        && continues
        && stopped_ago.is_some_and(|ago| ago < OVERTAKEN_FOR)
    {
        return Ok(());
    }
    let mut started_at = session
        .playback_started_at
        .clone()
        .filter(|_| continues)
        .unwrap_or_else(|| now.to_rfc3339());

    let asked_ago = session
        .stop_requested_at
        .as_deref()
        .and_then(parse_date)
        .and_then(|asked| (now - asked).to_std().ok());
    let disobeys = asked_ago
        .is_some_and(|ago| state.ws_hub.received_for(&session.id, ago) > OBEYS_WITHIN);
    let stop_requested_at = session.stop_requested_at.clone().filter(|_| continues && !disobeys);
    // Its first socket may be too new to be noted.
    let uses_socket = session.uses_socket || state.ws_hub.is_connected(&session.id);
    let stopping = stop_requested_at.is_some() && uses_socket;

    if let Reported::Item(item) = &reported
        && kind != ReportKind::Start
    {
        let superseded =
            continues && set_by_later_playback(state, &auth.user.id, &item.id, &started_at).await?;
        // A report of the same place again, or one after the stop, is no playing on.
        let plays_on = kind == ReportKind::Progress
            && !body.is_paused
            && !stopping
            && session.now_playing_item_id.is_some()
            && body.position_ticks != session.position_ticks;
        if superseded && plays_on {
            started_at = now.to_rfc3339();
        }
        if !superseded || plays_on {
            state
                .db
                .update_playback_position(
                    &auth.user.id,
                    &item.id,
                    body.position_ticks,
                    item.runtime_ticks,
                )
                .await?;
            state
                .db
                .set_position_playback_started_at(&auth.user.id, &item.id, &started_at)
                .await?;
        }
    }

    // The stop of the item before, overtaken by the start of this one.
    if kind == ReportKind::Stopped
        && matches!(reported, Reported::Item(_))
        && !continues
        && session.now_playing_item_id.is_some()
    {
        return Ok(());
    }
    let playback = if kind == ReportKind::Stopped {
        SessionPlayback {
            playback_item_id: session.playback_item_id,
            playback_started_at: session.playback_started_at,
            ..Default::default()
        }
    } else {
        SessionPlayback {
            item_id: id.map(str::to_string),
            position_ticks: body.position_ticks,
            is_paused: body.is_paused,
            audio_stream_index: body.audio_stream_index,
            subtitle_stream_index: body.subtitle_stream_index,
            media_source_id: body.media_source_id.clone(),
            play_method: body.play_method.clone(),
            playback_item_id: id.map(str::to_string),
            playback_started_at: Some(started_at),
            stop_requested_at,
        }
    };
    state.db.update_session_playback(&auth.session.id, &playback, now).await?;
    state.ws_hub.sessions_changed(&auth.user.id);
    Ok(())
}

/// Whether the user's position of the item was last set by a playback that started after
/// `started_at`.
async fn set_by_later_playback(
    state: &AppState,
    user_id: &str,
    item_id: &str,
    started_at: &str,
) -> Result<bool, ApiError> {
    let setter = state.db.position_playback_started_at(user_id, item_id).await?;
    let setter = setter.as_deref().and_then(parse_date);
    Ok(setter.zip(parse_date(started_at)).is_some_and(|(setter, this)| setter > this))
}

#[utoipa::path(
    post,
    path = "/Sessions/Playing",
    tag = "Sessions",
    summary = "Report that playback started",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_start(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    record_report(&state, &auth, &body, ReportKind::Start).await?;
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Sessions/Playing/Progress",
    tag = "Sessions",
    summary = "Report playback progress",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_progress(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    record_report(&state, &auth, &body, ReportKind::Progress).await?;
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Sessions/Playing/Stopped",
    tag = "Sessions",
    summary = "Report that playback stopped",
    request_body = PlaybackReportBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn report_playing_stopped(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlaybackReportBody>,
) -> Result<StatusCode, ApiError> {
    record_report(&state, &auth, &body, ReportKind::Stopped).await?;
    if let Some(ref psid) = body.play_session_id {
        let _ = state
            .transcode
            .stop_session_for_user(psid, &auth.user.id, auth.user.is_admin)
            .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/UserPlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item played",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_played(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state.db.set_item_played(&auth.user.id, &item.id, true).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    delete,
    path = "/UserPlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item unplayed",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_unplayed(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state.db.set_item_played(&auth.user.id, &item.id, false).await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/PlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item played",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_played_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_played(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    delete,
    path = "/Users/{user_id}/PlayedItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item unplayed",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_unplayed_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_unplayed(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    post,
    path = "/UserFavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item as a favorite",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn mark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item.id, true)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    delete,
    path = "/UserFavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Remove an item from favorites",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn unmark_favorite(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let ud = state
        .db
        .set_item_favorite(&auth.user.id, &item.id, false)
        .await?;
    Ok(Json(UserItemDataDto::from_row(&ud)))
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/FavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Mark an item as a favorite",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn mark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    mark_favorite(auth, State(state), Path(item_id)).await
}

#[utoipa::path(
    delete,
    path = "/Users/{user_id}/FavoriteItems/{item_id}",
    tag = "UserLibrary",
    summary = "Remove an item from favorites",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserItemDataDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn unmark_favorite_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<UserItemDataDto>, ApiError> {
    unmark_favorite(auth, State(state), Path(item_id)).await
}
