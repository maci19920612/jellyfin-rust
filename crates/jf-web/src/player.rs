use std::cell::Cell;
use std::rc::Rc;

use gloo_events::EventListener;
use gloo_timers::callback::{Interval, Timeout};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlVideoElement, KeyboardEvent};
use yew::prelude::*;

use crate::api;
use crate::icons;
use crate::models::{BaseItemDto, MediaSegmentDto, MediaStreamDto, SessionAuth};
use crate::playback_reports::Playing;
use crate::remote_commands::{CommandListener, RemoteCommand, PAUSED_LISTEN_MS};
use crate::taken_over::TakenOver;
use crate::skip_segment::{osd_auto_hides, SkipSegmentButton};

mod loaded;
use loaded::{
    LoadedBar, buffered_ranges, element_time_offset, loaded_ahead_secs, loaded_for,
    loaded_fractions, loaded_gradient_css, loaded_with_sent, playing_on_receiver,
};
mod reporter;
use reporter::{Now, Reporter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AspectRatio {
    Auto,
    Zoom,
    Stretch,
}

impl AspectRatio {
    fn label(self) -> &'static str {
        match self {
            AspectRatio::Auto => "Auto",
            AspectRatio::Zoom => "Zoom",
            AspectRatio::Stretch => "Stretch",
        }
    }

    fn css_object_fit(self) -> &'static str {
        match self {
            AspectRatio::Auto => "contain",
            AspectRatio::Zoom => "cover",
            AspectRatio::Stretch => "fill",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    RepeatAll,
    RepeatOne,
    None,
}

impl RepeatMode {
    fn label(self) -> &'static str {
        match self {
            RepeatMode::RepeatAll => "Repeat all",
            RepeatMode::RepeatOne => "Repeat one",
            RepeatMode::None => "None",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreset {
    Auto,
    Mbps8,
    Mbps6,
    Mbps4,
    Mbps3,
    Mbps1_5,
    Kbps720,
    Kbps420,
}

impl QualityPreset {
    fn label(self) -> &'static str {
        match self {
            QualityPreset::Auto => "Auto",
            QualityPreset::Mbps8 => "8 Mbps",
            QualityPreset::Mbps6 => "6 Mbps",
            QualityPreset::Mbps4 => "4 Mbps",
            QualityPreset::Mbps3 => "3 Mbps",
            QualityPreset::Mbps1_5 => "1.5 Mbps",
            QualityPreset::Kbps720 => "720 kbps",
            QualityPreset::Kbps420 => "420 kbps",
        }
    }

    fn summary_label(self) -> &'static str {
        match self {
            QualityPreset::Auto => "Auto 8 Mbps",
            other => other.label(),
        }
    }

    fn transcode_params(self) -> Option<(Option<u32>, u32)> {
        match self {
            QualityPreset::Auto => None,
            QualityPreset::Mbps8 => Some((None, 8_000_000)),
            QualityPreset::Mbps6 => Some((None, 6_000_000)),
            QualityPreset::Mbps4 => Some((Some(720), 4_000_000)),
            QualityPreset::Mbps3 => Some((Some(720), 3_000_000)),
            QualityPreset::Mbps1_5 => Some((Some(480), 1_500_000)),
            QualityPreset::Kbps720 => Some((Some(360), 720_000)),
            QualityPreset::Kbps420 => Some((Some(240), 420_000)),
        }
    }

    fn id_tag(self) -> &'static str {
        match self {
            QualityPreset::Auto => "auto",
            QualityPreset::Mbps8 => "8m",
            QualityPreset::Mbps6 => "6m",
            QualityPreset::Mbps4 => "4m",
            QualityPreset::Mbps3 => "3m",
            QualityPreset::Mbps1_5 => "1500k",
            QualityPreset::Kbps720 => "720k",
            QualityPreset::Kbps420 => "420k",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenMenu {
    None,
    Subtitles,
    Audio,
    SettingsMain,
    SettingsAspect,
    SettingsSpeed,
    SettingsQuality,
    SettingsRepeat,
}

#[derive(Properties, PartialEq)]
pub struct PlayerProps {
    pub auth: SessionAuth,
    pub item: BaseItemDto,
    pub initial_audio_index: Option<i32>,
    /// Negative is off; none is the user's preference.
    pub initial_subtitle_index: Option<i32>,
    #[prop_or(false)]
    pub restart: bool,
    /// Where to start, if not at the user's saved position.
    #[prop_or_default]
    pub start_secs: Option<f64>,
    pub on_close: Callback<()>,
    /// Another device goes on with the playback; `on_close` follows.
    pub on_taken_over: Callback<TakenOver>,
    pub on_switch_item: Callback<String>,
}

/// Where the player starts, in seconds.
fn start_position(restart: bool, handed_over: Option<f64>, saved_secs: f64) -> f64 {
    match handed_over {
        _ if restart => 0.0,
        Some(secs) => secs.max(0.0),
        None if saved_secs > 5.0 => saved_secs,
        None => 0.0,
    }
}

/// The subtitle to start with: the one asked for (negative is off), or the `preferred` one.
fn start_subtitle(asked: Option<i32>, preferred: impl FnOnce() -> Option<i32>) -> Option<i32> {
    match asked {
        Some(index) => (index >= 0).then_some(index),
        None => preferred(),
    }
}

fn format_hms(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn format_ends_at(remaining_secs: f64) -> Option<String> {
    if !remaining_secs.is_finite() || remaining_secs <= 0.0 {
        return None;
    }
    let now_ms = js_sys::Date::now();
    let end_ms = now_ms + remaining_secs * 1000.0;
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(end_ms));
    let h24 = d.get_hours();
    let m = d.get_minutes();
    let suffix = if h24 >= 12 { "PM" } else { "AM" };
    let h12 = match h24 % 12 {
        0 => 12,
        n => n,
    };
    Some(format!("Ends at {h12}:{m:02} {suffix}"))
}

fn format_speed(sp: f64) -> String {
    if (sp - 4.0).abs() < 0.01 {
        "4.0x".to_string()
    } else if (sp.fract()).abs() < 0.01 {
        format!("{}x", sp as i32)
    } else {
        format!("{sp}x")
    }
}

fn format_offset(sec: f64) -> String {
    if sec.abs() < 0.05 {
        "0s".to_string()
    } else if sec > 0.0 {
        format!("+{sec:.1}s")
    } else {
        format!("{sec:.1}s")
    }
}

/// The `videoWidth`×`videoHeight` a video element reported, with the key of that element.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedSize {
    video_key: String,
    width: u32,
    height: u32,
}

/// The size of the picture the player decodes now. `reported` is from the element with its
/// key: a new stream (quality, audio track, seek restart, direct-play fallback) gets a new
/// element, whose size is unknown until it reports one.
fn decoded_size_for(reported: Option<&DecodedSize>, video_key: &str) -> Option<(u32, u32)> {
    reported.filter(|r| r.video_key == video_key).map(|r| (r.width, r.height))
}

/// How many pixels the shorter side of the played picture may be under the source's before the
/// stream counts as scaled down: an encoder rounds odd sizes to even ones.
const SCALED_DOWN_TOLERANCE_PX: i64 = 2;

/// The "Video resolution" line of the playback info: the decoded size, and the file's own
/// when the stream is scaled down from it. The shorter sides are compared, as the element
/// reports an anamorphic picture at its display width and a rotated one turned. Until the
/// element knows its size the line is a placeholder, so the lines under it stay in place.
fn video_resolution_label(decoded: Option<(u32, u32)>, source: Option<(i32, i32)>) -> String {
    let Some((w, h)) = decoded.filter(|(w, h)| *w > 0 && *h > 0) else {
        return "Video resolution: …".to_string();
    };
    let scaled_from = source.filter(|(sw, sh)| *sw > 0 && *sh > 0).filter(|(sw, sh)| {
        i64::from(w.min(h)) + SCALED_DOWN_TOLERANCE_PX < i64::from(*sw.min(sh))
    });
    match scaled_from {
        Some((sw, sh)) => format!("Video resolution: {w}x{h} (source {sw}x{sh})"),
        None => format!("Video resolution: {w}x{h}"),
    }
}

fn episode_tooltip_label(ep: &BaseItemDto) -> String {
    match ep.episode_code() {
        Some(code) => format!("{code} - {}", ep.name),
        None => ep.name.clone(),
    }
}

fn resolve_episode_neighbors(
    episodes: &[BaseItemDto],
    current: &BaseItemDto,
) -> (Option<BaseItemDto>, Option<BaseItemDto>, Option<BaseItemDto>) {
    let include_specials = current.parent_index_number == Some(0);
    let mut ordered: Vec<&BaseItemDto> = episodes
        .iter()
        .filter(|e| include_specials || e.parent_index_number != Some(0))
        .collect();
    ordered.sort_by_key(|e| {
        (
            e.parent_index_number.unwrap_or(0),
            e.index_number.unwrap_or(0),
            e.name.to_ascii_lowercase(),
        )
    });
    let pos = ordered.iter().position(|e| e.id == current.id);
    let prev = pos
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| ordered.get(i))
        .map(|e| (*e).clone());
    let next = pos
        .and_then(|i| ordered.get(i + 1))
        .map(|e| (*e).clone());
    let first = ordered.first().map(|e| (*e).clone());
    (prev, next, first)
}

fn needs_remux_for_platform(
    item: &BaseItemDto,
    streams: &[MediaStreamDto],
    native_hls: bool,
) -> bool {
    needs_remux_with(item, streams, native_hls, &browser_can_play_type)
}

/// The container's MIME type for `canPlayType`; `None` for one no browser plays directly.
fn container_mime(container: &str) -> Option<&'static str> {
    match container {
        "mp4" | "m4v" | "mov" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mkv" | "matroska" => Some("video/x-matroska"),
        _ => None,
    }
}

/// The RFC 6381 codec string `canPlayType` takes for a video codec of the server's probe
/// (which gives no profile or level, so a common one stands in).
fn video_codec_string(codec: &str) -> Option<&'static str> {
    match codec {
        "h264" => Some("avc1.640028"),
        "hevc" | "h265" => Some("hvc1.1.6.L120.90"),
        "vp8" => Some("vp8"),
        "vp9" => Some("vp09.00.10.08"),
        "av1" => Some("av01.0.05M.08"),
        _ => None,
    }
}

fn audio_codec_string(codec: &str) -> Option<&'static str> {
    match codec {
        "aac" => Some("mp4a.40.2"),
        "mp3" => Some("mp3"),
        "opus" => Some("opus"),
        "vorbis" => Some("vorbis"),
        "flac" => Some("flac"),
        "ac3" => Some("ac-3"),
        "eac3" => Some("ec-3"),
        _ => None,
    }
}

/// Whether the file has to be remuxed or transcoded because the browser cannot play it as it
/// is. `can_play(mime)` is the browser's `canPlayType` answer: non-empty means it can.
///
/// Browsers that play HLS natively (Safari, iOS) keep a short allow-list instead, since their
/// `canPlayType` says "maybe" to containers and codecs that then fail silently.
fn needs_remux_with(
    item: &BaseItemDto,
    streams: &[MediaStreamDto],
    native_hls: bool,
    can_play: &dyn Fn(&str) -> bool,
) -> bool {
    let container = item
        .container
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    // Matroska reports several names, such as "matroska,webm".
    let container = container.split(',').next().unwrap_or("").trim().to_string();
    let lower = |s: &MediaStreamDto| s.codec.as_deref().unwrap_or("").to_ascii_lowercase();
    let video = streams.iter().find(|s| s.stream_type == "Video").map(lower);
    // The default (or first) audio stream; silent videos (0 audio tracks) are direct-playable.
    let audio = streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .find(|s| s.is_default)
        .or_else(|| streams.iter().find(|s| s.stream_type == "Audio"))
        .map(lower);

    if native_hls {
        if !matches!(container.as_str(), "mp4" | "m4v" | "mov") {
            return true;
        }
        // Avoid hev1-tagged HEVC / VP9 / AV1 / MPEG4 failing silently on Safari/iOS
        if video.as_deref().is_some_and(|vc| vc != "h264") {
            return true;
        }
        return audio
            .as_deref()
            .is_some_and(|ac| !matches!(ac, "aac" | "mp3" | "ac3" | "eac3"));
    }

    let Some(mime) = container_mime(&container) else {
        return true;
    };
    let mut codecs = Vec::new();
    if let Some(vc) = &video {
        match video_codec_string(vc) {
            Some(c) => codecs.push(c),
            None => return true,
        }
    }
    if let Some(ac) = &audio {
        match audio_codec_string(ac) {
            Some(c) => codecs.push(c),
            None => return true,
        }
    }
    let typed = |mime: &str| {
        if codecs.is_empty() {
            mime.to_string()
        } else {
            format!(r#"{mime}; codecs="{}""#, codecs.join(", "))
        }
    };
    if can_play(&typed(mime)) {
        return false;
    }
    // The probe names WebM files "matroska" too. As upstream, a file is WebM only when every
    // stream is VP8/VP9/AV1 video or Opus/Vorbis audio, with no subtitles or other streams (a sidecar file is no stream of it).
    let webm_streams = streams.iter().filter(|s| !s.is_external).all(|s| {
        let codec = s.codec.as_deref().unwrap_or("").to_ascii_lowercase();
        match s.stream_type.as_str() {
            "Video" => matches!(codec.as_str(), "vp8" | "vp9" | "av1"),
            "Audio" => matches!(codec.as_str(), "opus" | "vorbis"),
            _ => false,
        }
    });
    let is_matroska = mime == "video/x-matroska";
    !(is_matroska && webm_streams && can_play(&typed("video/webm")))
}

/// Whether a direct play that failed with MediaError `code` is retried as a remux or transcode:
/// a decode or unsupported-source error, once per item.
fn direct_play_fallback(is_direct: bool, code: u16, already_fell_back: bool) -> bool {
    is_direct && matches!(code, 3 | 4) && !already_fell_back
}

/// Whether the element plays a stream of the whole item: its own time is then the item's, its
/// length the item's, and a seek is one of the element, wherever it goes. Direct play always is,
/// and native HLS if the item's `runtime_ticks` are known, as its playlist lists every segment.
/// (On an iPhone the element's full screen is Apple's player, which knows nothing else.) Any
/// other transcode starts at the position asked for, and each seek asks for a new one.
fn plays_whole_item(is_direct: bool, native_hls: bool, runtime_ticks: Option<i64>) -> bool {
    is_direct || (native_hls && runtime_ticks.is_some_and(|ticks| ticks > 0))
}

/// Where the media a token must cover starts: a stream of the whole item is needed from its start
/// whatever its resume point, as a seek back can come later.
fn token_start(whole_item: bool, start_secs: f64) -> f64 {
    if whole_item { 0.0 } else { start_secs }
}

/// `can_play(mime)` answered from `cache` when asked before.
fn memoized_can_play(
    cache: &std::cell::RefCell<std::collections::HashMap<String, bool>>,
    mime: &str,
    can_play: &dyn Fn(&str) -> bool,
) -> bool {
    if let Some(known) = cache.borrow().get(mime) {
        return *known;
    }
    let answer = can_play(mime);
    cache.borrow_mut().insert(mime.to_string(), answer);
    answer
}

thread_local! {
    static CAN_PLAY_CACHE: std::cell::RefCell<std::collections::HashMap<String, bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The browser's `canPlayType` answer, asked once per MIME type (it needs a new element, and the
/// player decides on every render).
fn browser_can_play_type(mime: &str) -> bool {
    CAN_PLAY_CACHE.with(|cache| memoized_can_play(cache, mime, &ask_browser_can_play_type))
}

#[cfg(target_arch = "wasm32")]
fn ask_browser_can_play_type(mime: &str) -> bool {
    use wasm_bindgen::JsCast;
    gloo_utils::document()
        .create_element("video")
        .ok()
        .and_then(|el| el.dyn_into::<HtmlVideoElement>().ok())
        .map(|v| !v.can_play_type(mime).is_empty())
        .unwrap_or(false)
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_browser_can_play_type(_mime: &str) -> bool {
    false
}

#[cfg(target_arch = "wasm32")]
fn browser_supports_hevc() -> bool {
    use wasm_bindgen::JsCast;
    gloo_utils::document()
        .create_element("video")
        .ok()
        .and_then(|el| el.dyn_into::<HtmlVideoElement>().ok())
        .map(|v| {
            let res = v.can_play_type(r#"video/mp4; codecs="hvc1.1.6.L120.90""#);
            !res.is_empty()
        })
        .unwrap_or(false)
}

#[cfg(not(target_arch = "wasm32"))]
fn browser_supports_hevc() -> bool {
    false
}

/// Decides whether to play through the browser's native HLS stack, given the
/// browser's `canPlayType("application/vnd.apple.mpegurl")` answer and its user agent.
///
/// Only WebKit browsers qualify: macOS Safari, iOS Safari and every other iOS browser
/// (iPhone Chrome reports `CriOS/`, not `Chrome/`). Chromium-based browsers (desktop
/// Chrome since its built-in HLS player, Edge, Android Chrome) also answer "maybe",
/// but their HLS player rejects the server's live, still-transcoding playlist with
/// `DEMUXER_ERROR_COULD_NOT_PARSE`, so they stay on progressive fMP4.
fn native_hls_preferred(can_play_hls: &str, user_agent: &str) -> bool {
    let is_chromium = user_agent.contains("Chrome/") || user_agent.contains("Chromium/");
    !can_play_hls.is_empty() && !is_chromium
}

/// Returns true when the player should use native Apple HLS (`application/vnd.apple.mpegurl`)
/// playback; see [`native_hls_preferred`]. Everything else uses progressive fMP4.
#[cfg(target_arch = "wasm32")]
fn browser_supports_native_hls() -> bool {
    let user_agent = gloo_utils::window()
        .navigator()
        .user_agent()
        .unwrap_or_default();
    gloo_utils::document()
        .create_element("video")
        .ok()
        .and_then(|el| el.dyn_into::<HtmlVideoElement>().ok())
        .map(|v| native_hls_preferred(&v.can_play_type("application/vnd.apple.mpegurl"), &user_agent))
        .unwrap_or(false)
}

#[cfg(not(target_arch = "wasm32"))]
fn browser_supports_native_hls() -> bool {
    false
}

/// The stream URL for the player. `stream_token` is an item token for `item_id`; the server
/// writes its own tokens into HLS playlists. With `whole_item` (see [`plays_whole_item`]) an HLS
/// stream only begins to play at `start_secs`; otherwise it consists of what follows that.
fn build_stream_url_for_platform(
    item_id: &str,
    stream_token: &str,
    is_direct: bool,
    quality: QualityPreset,
    start_secs: f64,
    audio_idx: Option<i32>,
    use_hls: bool,
    whole_item: bool,
    play_session_id: &str,
) -> String {
    if is_direct && quality == QualityPreset::Auto {
        return format!("/Videos/{item_id}/stream?static=true&stream_token={stream_token}");
    }
    let mut url = if use_hls {
        format!(
            "/Videos/{item_id}/master.m3u8?stream_token={stream_token}\
             &playSessionId={play_session_id}"
        )
    } else {
        // The play session lets the player ask how much of the stream was sent (its loaded bar).
        let mut u = format!(
            "/Videos/{item_id}/transcode.mp4?stream_token={stream_token}&playSessionId={play_session_id}"
        );
        if browser_supports_hevc() {
            u.push_str("&allowHevc=true");
        }
        u
    };
    if start_secs > 0.5 {
        let ticks = (start_secs * 10_000_000.0) as i64;
        url.push_str(&format!("&startTimeTicks={ticks}"));
    }
    if use_hls && whole_item {
        url.push_str("&wholeItem=true");
    }
    if let Some(a) = audio_idx {
        url.push_str(&format!("&audioStreamIndex={a}"));
    }
    if let Some((max_h, bitrate)) = quality.transcode_params() {
        if let Some(h) = max_h {
            url.push_str(&format!("&maxHeight={h}"));
        }
        url.push_str(&format!("&videoBitrate={bitrate}"));
    }
    url
}

/// How many seconds of the fMP4 stream of `play_session_id` the server has sent.
fn stream_progress_url(item_id: &str, play_session_id: &str) -> String {
    format!("/Videos/{item_id}/StreamProgress?playSessionId={play_session_id}")
}

/// WebVTT subtitles of `item_id`, from `start_ticks` on for a transcode that starts there.
fn subtitle_url(
    item_id: &str,
    sub_index: i32,
    stream_token: &str,
    start_ticks: Option<i64>,
) -> String {
    let mut url = format!(
        "/Videos/{item_id}/{item_id}/Subtitles/{sub_index}/Stream.vtt?stream_token={stream_token}"
    );
    if let Some(ticks) = start_ticks {
        url.push_str(&format!("&startTimeTicks={ticks}"));
    }
    url
}

/// The fMP4 transcode a Cast receiver plays, capped by the Chromecast quality setting.
fn cast_stream_url(
    item_id: &str,
    stream_token: &str,
    audio_idx: Option<i32>,
    quality: Option<(Option<u32>, u32)>,
) -> String {
    let mut url = format!("/Videos/{item_id}/transcode.mp4?stream_token={stream_token}");
    if let Some(a) = audio_idx {
        url.push_str(&format!("&audioStreamIndex={a}"));
    }
    if let Some((max_h, bitrate)) = quality {
        if let Some(h) = max_h {
            url.push_str(&format!("&maxHeight={h}"));
        }
        url.push_str(&format!("&videoBitrate={bitrate}"));
    }
    url
}

/// How long the item token of a stream URL must live. Direct play and native HLS keep using the
/// URL (or tokens derived from it, which the server caps at its expiry) until the end of the
/// item; only a progressive fMP4 transcode is one response authorized when it starts.
fn stream_token_need(
    is_direct: bool,
    native_hls: bool,
    duration_secs: f64,
    start_secs: f64,
) -> api::TokenNeed {
    if !is_direct && !native_hls {
        return api::TokenNeed::Short;
    }
    let remaining_secs = if duration_secs > 0.0 {
        duration_secs - start_secs
    } else {
        f64::INFINITY
    };
    api::TokenNeed::Covering { remaining_secs }
}

/// Mints (or reuses) an item token and loads the item on the connected Cast receiver, which
/// fetches the stream, poster and subtitles itself.
async fn load_item_on_cast(
    auth: &SessionAuth,
    item: &BaseItemDto,
    audio_idx: Option<i32>,
    quality: Option<(Option<u32>, u32)>,
    subtitle: Option<&MediaStreamDto>,
    start_secs: f64,
) -> Result<(), String> {
    // The receiver plays the whole item from `start_secs` with this one token.
    let runtime_secs = item.run_time_ticks.map_or(0.0, |t| t as f64 / 10_000_000.0);
    let need = stream_token_need(true, false, runtime_secs, start_secs);
    let token = api::item_stream_token(auth, &item.id, need).await?;
    let to_absolute = crate::cast::to_absolute_url;
    let stream = to_absolute(&cast_stream_url(&item.id, &token, audio_idx, quality));
    let poster = to_absolute(&api::item_image_url(item, "Primary", Some(&token)));
    let vtt = subtitle.map(|sub| to_absolute(&subtitle_url(&item.id, sub.index, &token, None)));
    crate::cast::load_media_on_cast(
        &stream,
        "video/mp4",
        &item.name,
        item.series_name.as_deref(),
        Some(&poster),
        vtt.as_deref(),
        start_secs,
    )
    .await
}

/// An item token, and the stream URL (item, seek generation, direct play) it was fetched for.
#[derive(Debug, Clone, PartialEq)]
struct UrlToken {
    for_url: (String, u64, bool),
    token: String,
}

#[cfg(test)]
fn build_stream_url(
    item_id: &str,
    token: &str,
    is_direct: bool,
    quality: QualityPreset,
    start_secs: f64,
    audio_idx: Option<i32>,
) -> String {
    build_stream_url_for_platform(
        item_id,
        token,
        is_direct,
        quality,
        start_secs,
        audio_idx,
        false,
        false,
        "hls-default",
    )
}

#[derive(Debug, Clone, PartialEq)]
struct VttCue {
    start: f64,
    end: f64,
    text: String,
}

fn parse_vtt_ts(raw: &str) -> Option<f64> {
    let clean = raw.trim().split_whitespace().next()?;
    let parts: Vec<&str> = clean.split(':').collect();
    match parts.as_slice() {
        [h, m, s] => {
            let h: f64 = h.parse().ok()?;
            let m: f64 = m.parse().ok()?;
            let s: f64 = s.replace(',', ".").parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + s)
        }
        [m, s] => {
            let m: f64 = m.parse().ok()?;
            let s: f64 = s.replace(',', ".").parse().ok()?;
            Some(m * 60.0 + s)
        }
        _ => None,
    }
}

fn strip_vtt_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn parse_vtt_cues(raw: &str) -> Vec<VttCue> {
    let normalized = raw.replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((lhs, rhs)) = lines[ts_idx].split_once("-->") else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs), parse_vtt_ts(rhs)) else {
            continue;
        };
        let text = strip_vtt_tags(&lines[ts_idx + 1..].join("\n"))
            .trim()
            .to_string();
        if !text.is_empty() && end > start {
            cues.push(VttCue { start, end, text });
        }
    }
    cues
}

fn should_show_buffering_on_stall(ready_state: u16, paused: bool) -> bool {
    // Safari/WebKit fires `stalled` when network downloads pause (e.g. HLS segment buffered ahead)
    // even while the video is actively playing (readyState >= HAVE_FUTURE_DATA = 3).
    !paused && ready_state < 3
}

fn should_clear_buffering_on_timeupdate(
    ready_state: u16,
    paused: bool,
    current_time: f64,
    prev_time: f64,
) -> bool {
    if !paused && current_time > prev_time + 0.01 {
        return true;
    }
    ready_state >= 3 && (current_time > 0.05 || !paused)
}

/// What the centre of the player shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CenterOverlay {
    /// The error card.
    Error,
    /// The "Tap to Play" button: the browser refused to start playback by itself.
    TapToPlay,
    /// The loading spinner.
    Spinner,
    Nothing,
}

/// Whether a rejected `play()` means the browser refused to start playback without a user
/// gesture (`NotAllowedError`), rather than, say, a new source interrupting it (`AbortError`).
fn is_play_refusal(error: &wasm_bindgen::JsValue) -> bool {
    js_sys::Reflect::get(error, &wasm_bindgen::JsValue::from_str("name"))
        .ok()
        .and_then(|name| name.as_string())
        .is_some_and(|name| name == "NotAllowedError")
}

fn center_overlay(
    has_error: bool,
    autoplay_blocked: bool,
    is_paused: bool,
    is_buffering: bool,
) -> CenterOverlay {
    if has_error {
        CenterOverlay::Error
    } else if autoplay_blocked && is_paused {
        CenterOverlay::TapToPlay
    } else if is_buffering {
        CenterOverlay::Spinner
    } else {
        CenterOverlay::Nothing
    }
}

/// Whether a stream that failed with `MediaError` `code` may restart by itself (at the current
/// position, with a new URL and so a fresh item token if needed).
/// - Transcodes: the server stops idle HLS sessions, after which their segments answer 404. Such
///   a failed load or a dropped connection can surface as a network (2) or a decode (3) error.
/// - Direct play: a network error (2), such as the 401 of a Range request after the URL's item
///   token expired during a long pause. A decode error would recur with the same file.
///
/// An unsupported source (4), such as a busy server's 503, would fail the same way again.
fn is_restartable_stream_error(code: u16, is_direct: bool) -> bool {
    code == 2 || (!is_direct && code == 3)
}

/// Whether the refusal the server reports, `seconds_ago` before the player asked, refused the
/// stream the player asked for `ms_since_stream_start` before that, rather than an earlier
/// stream (allowing 2 s for the network and the request's way to the server).
fn refusal_explains_failure(seconds_ago: f64, ms_since_stream_start: f64) -> bool {
    seconds_ago >= 0.0 && seconds_ago * 1000.0 <= ms_since_stream_start + 2_000.0
}

/// What the error card says when the server's transcode limit `limit` (its setting, such as
/// `max_transcodes_per_user`), which is `max`, refused the stream.
fn transcode_limit_message(limit: &str, max: u32) -> String {
    let (videos, need) = if max == 1 {
        ("1 video".to_string(), "needs")
    } else {
        (format!("{max} videos"), "need")
    };
    match limit {
        "max_transcodes_per_user" | "max_remuxes_per_user" => {
            let what = if limit == "max_transcodes_per_user" {
                "transcoding"
            } else {
                "remuxing"
            };
            format!(
                "You are already playing {videos} that {need} {what}, the most one account may \
                 play at once. Stop one of them, or ask the server admin to raise {limit}."
            )
        }
        "max_transcodes" | "max_remuxes" => {
            let what = if limit == "max_transcodes" {
                "transcoding"
            } else {
                "remuxing"
            };
            format!(
                "The server is already {what} {videos}, the most it does at once for all \
                 users. Try again when one ends, or ask the server admin to raise {limit}."
            )
        }
        other => format!("The server's limit {other} ({max}) is reached. Try again later."),
    }
}

/// Least wall time between two automatic restarts of a failed stream.
const AUTO_RESTART_INTERVAL_MS: f64 = 10_000.0;

/// What a stream error leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorAction {
    /// Restart at the current position with a new play session now.
    Restart,
    /// The user had paused: stay paused without an error card, and restart on the next Play.
    RestartOnPlay,
    /// Show the error card.
    ShowError,
}

/// Automatic restarts of a failed stream: at most one per [`AUTO_RESTART_INTERVAL_MS`], none
/// while the previous restart has not played yet (so a stream that keeps failing ends on the
/// error card), and never one that resumes a stream the user paused.
#[derive(Debug, Default)]
struct AutoRestart {
    last_ms: Option<f64>,
    awaiting_playback: bool,
    /// A restart waits for the user to press Play.
    pending: bool,
}

impl AutoRestart {
    /// Decides what an error does. `restartable` comes from [`is_restartable_stream_error`];
    /// `paused` is whether the user had paused playback.
    fn on_error(&mut self, restartable: bool, paused: bool, now_ms: f64) -> ErrorAction {
        let too_soon = self
            .last_ms
            .is_some_and(|last| now_ms - last < AUTO_RESTART_INTERVAL_MS);
        if !restartable || self.awaiting_playback || too_soon {
            self.pending = false;
            return ErrorAction::ShowError;
        }
        if paused {
            self.pending = true;
            return ErrorAction::RestartOnPlay;
        }
        self.record(now_ms);
        ErrorAction::Restart
    }

    /// The user pressed Play. True if a restart was pending: the caller restarts the stream.
    fn on_play(&mut self, now_ms: f64) -> bool {
        if !std::mem::take(&mut self.pending) {
            return false;
        }
        self.record(now_ms);
        true
    }

    /// The stream is playing: a later failure may restart it again, and nothing is pending.
    fn played(&mut self) {
        self.awaiting_playback = false;
        self.pending = false;
    }

    fn record(&mut self, now_ms: f64) {
        self.last_ms = Some(now_ms);
        self.awaiting_playback = true;
    }
}

fn resolve_displayed_time(current_time: f64, scrubbing_time: Option<f64>) -> f64 {
    scrubbing_time.unwrap_or(current_time).max(0.0)
}

fn try_video_webkit_enter_fullscreen(video_ref: &NodeRef) -> bool {
    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
        let v_js: wasm_bindgen::JsValue = v.into();
        for name in ["webkitEnterFullscreen", "webkitEnterFullScreen"] {
            if let Ok(fn_val) = js_sys::Reflect::get(&v_js, &wasm_bindgen::JsValue::from_str(name))
                && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                && func.call0(&v_js).is_ok()
            {
                return true;
            }
        }
    }
    false
}

#[function_component(VideoPlayer)]
pub fn video_player(props: &PlayerProps) -> Html {
    let video_ref = use_node_ref();
    let root_ref = use_node_ref();

    let streams = use_state(|| props.item.media_streams.clone());
    let episode_neighbors = use_state(|| {
        (
            Option::<(String, String)>::None,
            Option::<(String, String)>::None,
            Option::<String>::None,
        )
    });
    let quality = use_state(|| QualityPreset::Auto);
    // Set once a direct play failed to decode: the item is then remuxed or transcoded.
    let direct_play_failed = use_state(|| false);
    let aspect = use_state(|| AspectRatio::Auto);
    let repeat_mode = use_state(|| RepeatMode::None);
    let show_sub_offset = use_state(|| false);
    let show_playback_info = use_state(|| false);
    let sub_offset_secs = use_state(|| 0.0_f64);
    let sub_cues = use_state(Vec::<VttCue>::new);
    let media_segments = use_state(Vec::<MediaSegmentDto>::new);
    let skipped_segment_ids = use_state(Vec::<String>::new);
    let dismissed_segment_ids = use_state(Vec::<String>::new);
    let cast_device = use_state(crate::cast::connected_device_name);
    // Set when this player hands playback to the receiver; a session that was already
    // connected when the player opened leaves the local video playing.
    let cast_from_here = use_state(|| false);
    let cast_notice = use_state(|| Option::<String>::None);

    let audio_idx = use_state(|| props.initial_audio_index);
    let subtitle_idx = use_state(|| {
        start_subtitle(props.initial_subtitle_index, || {
            let prefs = api::load_subtitle_prefs();
            api::select_default_subtitle(&props.item.media_streams, &prefs)
        })
    });
    let base_offset = use_state(|| {
        let saved = props.item.user_data.as_ref().map_or(0, |u| u.playback_position_ticks);
        start_position(props.restart, props.start_secs, saved as f64 / 10_000_000.0)
    });
    let seek_generation = use_state(|| 0u64);
    let loaded = use_state_eq(LoadedBar::default);
    let decoded_size = use_state_eq(|| Option::<DecodedSize>::None);
    // How many seconds the server has sent of the fMP4 stream of a play session.
    let server_sent = use_state_eq(|| Option::<(String, f64)>::None);
    let current_time = use_state(|| *base_offset);
    let scrubbing_time = use_state(|| Option::<f64>::None);
    // Trickplay preview: the sheets to use, and the position (0–1) under a mouse or pen.
    let trickplay = use_state(|| crate::trickplay::for_item(&props.item, crate::trickplay::screen_device_px()));
    let scrub_hover = use_state(|| Option::<f64>::None);
    let scrub_row_ref = use_node_ref();
    let duration_secs = use_state(|| {
        props
            .item
            .run_time_ticks
            .map(|t| t as f64 / 10_000_000.0)
            .unwrap_or(0.0)
    });
    let is_paused = use_state(|| false);
    let is_buffering = use_state(|| true);
    let last_video_time = use_mut_ref(|| 0.0_f64);
    let autoplay_blocked = use_state(|| false);
    let playback_error = use_state(|| Option::<String>::None);
    let auto_restart = use_mut_ref(AutoRestart::default);
    let stream_started_ms = use_mut_ref(|| 0.0_f64);
    let mount_nonce = use_state(|| (js_sys::Date::now() as u64) & 0xFFFF_FFFF);
    let volume = use_state(|| 1.0_f64);
    let muted = use_state(|| false);
    let playback_rate = use_state(|| 1.0_f64);
    let is_fav = use_state(|| {
        props
            .item
            .user_data
            .as_ref()
            .map(|u| u.is_favorite)
            .unwrap_or(false)
    });
    let open_menu = use_state(|| OpenMenu::None);
    let osd_visible = use_state(|| true);
    let osd_hovered = use_state(|| false);
    let skip_hovered = use_state(|| false);
    let activity_tick = use_state(|| 0u32);

    let subtitle_streams: Vec<MediaStreamDto> = streams
        .iter()
        .filter(|s| s.stream_type == "Subtitle")
        .cloned()
        .collect();
    let audio_streams: Vec<MediaStreamDto> = streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .cloned()
        .collect();
    let video_stream = streams.iter().find(|s| s.stream_type == "Video").cloned();

    let use_native_hls = browser_supports_native_hls();
    let default_audio_idx = audio_streams
        .iter()
        .find(|s| s.is_default)
        .or_else(|| audio_streams.first())
        .map(|s| s.index);
    // Only another track than the default one needs a transcode; resuming does not, as a direct
    // play seeks the element itself.
    let audio_switched = audio_idx.is_some() && *audio_idx != default_audio_idx;
    let is_direct = !needs_remux_for_platform(&props.item, &streams, use_native_hls)
        && *quality == QualityPreset::Auto
        && !audio_switched
        && !*direct_play_failed;
    let whole_item = plays_whole_item(is_direct, use_native_hls, props.item.run_time_ticks);

    // What the reports to the server say; `now` is filled in below, once the stream is known.
    let reporter = Reporter {
        token: props.auth.token.clone(),
        video: video_ref.clone(),
        now: use_mut_ref(Now::default),
        active: (*use_memo((), |_| Rc::new(Cell::new(false)))).clone(),
    };
    // However the player is left (its own Back, the browser's, another item), its playback ends.
    // This comes before the element is emptied below, as cleanups run in order.
    {
        let reporter = reporter.clone();
        use_effect_with((), move |_| move || reporter.stopped());
    }

    // Focus root on mount for keyboard shortcuts & abort active video HTTP stream on unmount
    {
        let root_ref = root_ref.clone();
        let video_ref = video_ref.clone();
        use_effect_with((), move |_| {
            if let Some(el) = root_ref.cast::<web_sys::HtmlElement>() {
                let _ = el.focus();
            }
            move || {
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    let _ = v.pause();
                    let _ = v.remove_attribute("src");
                    v.load();
                }
            }
        });
    }

    // Auto-hide OSD & cursor after 3s of inactivity while playing & no menu open or OSD hovered
    {
        let osd_visible = osd_visible.clone();
        let paused = *is_paused;
        let menu = *open_menu;
        let hovered = (*osd_hovered, *skip_hovered);
        use_effect_with((*activity_tick, paused, menu, hovered), move |_| {
            let timer = if osd_auto_hides(paused, menu != OpenMenu::None, hovered.0, hovered.1) {
                Some(Timeout::new(3_000, move || {
                    osd_visible.set(false);
                }))
            } else {
                osd_visible.set(true);
                None
            };
            move || drop(timer)
        });
    }

    // Fetch PlaybackInfo
    {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let streams = streams.clone();
        let duration_secs = duration_secs.clone();
        use_effect_with(item_id.clone(), move |_| {
            spawn_local(async move {
                if let Ok(info) = api::fetch_playback_info(&auth, &item_id).await
                    && let Some(src) = info.media_sources.first()
                {
                    if !src.media_streams.is_empty() {
                        streams.set(src.media_streams.clone());
                    }
                    if let Some(rt) = src.run_time_ticks
                        && rt > 0
                    {
                        duration_secs.set(rt as f64 / 10_000_000.0);
                    }
                }
            });
            || ()
        });
    }

    // Fetch Media Segments (Intro / Outro / Recap / Preview / Commercial) for Skip button & Auto Skip
    {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let media_segments = media_segments.clone();
        let skipped_segment_ids = skipped_segment_ids.clone();
        let dismissed_segment_ids = dismissed_segment_ids.clone();
        use_effect_with(item_id.clone(), move |_| {
            skipped_segment_ids.set(Vec::new());
            dismissed_segment_ids.set(Vec::new());
            spawn_local(async move {
                if let Ok(segs) = api::fetch_media_segments(&auth, &item_id).await {
                    media_segments.set(segs);
                } else {
                    media_segments.set(Vec::new());
                }
            });
            || ()
        });
    }

    // Every new stream URL (start, seek, quality or audio change, restart, retry: each bumps the
    // seek generation; or a switch between direct play and transcoding) waits for an item token
    // fetched for it. `item_stream_token` reuses the cached token only while it lives long enough
    // for this URL (direct play: the rest of the item plus 30 minutes), so a token never changes
    // under a playing URL.
    let url_token = use_state(|| Option::<UrlToken>::None);
    let wanted_url = use_mut_ref(|| (String::new(), 0u64, false));
    let for_url = (props.item.id.clone(), *seek_generation, is_direct);
    {
        let auth = props.auth.clone();
        let url_token = url_token.clone();
        let wanted_url = wanted_url.clone();
        let playback_error = playback_error.clone();
        let is_buffering = is_buffering.clone();
        let need = stream_token_need(
            is_direct,
            use_native_hls,
            *duration_secs,
            token_start(whole_item, *base_offset),
        );
        use_effect_with(for_url.clone(), move |for_url| {
            let for_url = for_url.clone();
            *wanted_url.borrow_mut() = for_url.clone();
            spawn_local(async move {
                let result = api::item_stream_token(&auth, &for_url.0, need).await;
                // A later seek has asked for its own token meanwhile.
                if *wanted_url.borrow() != for_url {
                    return;
                }
                match result {
                    Ok(token) => url_token.set(Some(UrlToken { for_url, token })),
                    Err(err) => {
                        is_buffering.set(false);
                        playback_error.set(Some(format!("Could not authorize the stream ({err})")));
                    }
                }
            });
            || ()
        });
    }
    let stream_token = url_token
        .as_ref()
        .filter(|t| t.for_url == for_url)
        .map(|t| t.token.clone());

    let hls_session_id = format!(
        "hls-{}-{}-{}-{}-{}",
        props.item.id.chars().take(10).collect::<String>(),
        *mount_nonce,
        *seek_generation,
        (*audio_idx).unwrap_or(0),
        quality.id_tag()
    );
    let stream_url = stream_token.as_deref().map(|token| {
        build_stream_url_for_platform(
            &props.item.id,
            token,
            is_direct,
            *quality,
            *base_offset,
            *audio_idx,
            use_native_hls,
            whole_item,
            &hls_session_id,
        )
    });
    *reporter.now.borrow_mut() = Now {
        playing: Playing {
            item_id: props.item.id.clone(),
            seconds: *current_time,
            paused: *is_paused,
            audio_index: audio_idx.or(default_audio_idx),
            subtitle_index: *subtitle_idx,
            transcoding: !is_direct,
            hls_session: (use_native_hls && !is_direct).then(|| hls_session_id.clone()),
        },
        offset: element_time_offset(whole_item, *base_offset),
    };

    // Reports the start, and then each pause and change of tracks; and every 10 s while it plays.
    // A pause is reported once: the server lists a paused session for 15 minutes.
    let start_reported = use_state(|| false);
    {
        let reporter = reporter.clone();
        let start_reported = start_reported.clone();
        use_effect_with((*is_paused, *audio_idx, *subtitle_idx), move |_| {
            reporter.report(Some(Callback::from(move |()| start_reported.set(true))));
        });
    }
    {
        let reporter = reporter.clone();
        use_effect_with(*is_paused, move |paused| {
            let interval = (!*paused).then(|| Interval::new(10_000, move || reporter.report(None)));
            move || drop(interval)
        });
    }

    // Listens for commands of other devices while it plays, and for as long into a pause as the
    // server lists it. Not before the server knows of this playback: it sends a session that
    // connects the stop it missed in the one before.
    let page_left = use_state(|| false);
    // Closing goes back in the browser's history, which takes a moment: a second Stop or click
    // would go back once more. Shared by all renders, and over when the page is shown again.
    let closing = (*use_memo((), |_| Rc::new(Cell::new(false)))).clone();
    let paused_long = use_state(|| false);
    let on_command = use_mut_ref(|| Option::<Callback<RemoteCommand>>::None);
    {
        let paused_long = paused_long.clone();
        use_effect_with(*is_paused, move |paused| {
            let timer = if *paused {
                Some(Timeout::new(PAUSED_LISTEN_MS, move || paused_long.set(true)))
            } else {
                paused_long.set(false);
                None
            };
            move || drop(timer)
        });
    }
    {
        let token = props.auth.token.clone();
        let on_command = on_command.clone();
        let listens = *start_reported && !*page_left && !*paused_long;
        use_effect_with(listens, move |listens| {
            let listener = listens.then(|| {
                let run = Callback::from(move |command| {
                    // The latest render's, which knows the state the command finds.
                    let latest = on_command.borrow().clone();
                    if let Some(latest) = latest {
                        latest.emit(command);
                    }
                });
                CommandListener::new(&token, run)
            });
            move || drop(listener)
        });
    }
    // A page that is closed or left for another site can only say so now. The browser may keep it
    // and show it again (its back/forward cache), playing on.
    {
        let reporter = reporter.clone();
        let page_left = page_left.clone();
        let closing = closing.clone();
        use_effect_with((), move |_| {
            let window = gloo_utils::window();
            let on_leave = {
                let (reporter, page_left) = (reporter.clone(), page_left.clone());
                let was_active = Rc::new(Cell::new(false));
                let on_hide = {
                    let was_active = was_active.clone();
                    let (reporter, page_left) = (reporter.clone(), page_left.clone());
                    EventListener::new(&window, "pagehide", move |_| {
                        was_active.set(reporter.stopped_leaving());
                        page_left.set(true);
                    })
                };
                let on_show = EventListener::new(&window, "pageshow", move |_| {
                    closing.set(false);
                    let sent = {
                        let page_left = page_left.clone();
                        Callback::from(move |()| page_left.set(false))
                    };
                    if !(was_active.replace(false) && reporter.back(sent)) {
                        page_left.set(false);
                    }
                });
                (on_hide, on_show)
            };
            move || drop(on_leave)
        });
    }

    let video_key = format!("{}:{}", stream_url.as_deref().unwrap_or(""), *seek_generation);

    // For a remux or transcode the element reports only the seconds it has parsed as loaded,
    // though it has downloaded more: every 2 s while such a stream plays, ask the server how
    // much of it was sent.
    {
        let token = props.auth.token.clone();
        let item_id = props.item.id.clone();
        let server_sent = server_sent.clone();
        let poll = stream_url.is_some() && !is_direct && !use_native_hls;
        use_effect_with((poll, hls_session_id.clone()), move |(poll, sid)| {
            let interval = poll.then(|| {
                let sid = sid.clone();
                Interval::new(2_000, move || {
                    let url = stream_progress_url(&item_id, &sid);
                    let (token, sid, server_sent) = (token.clone(), sid.clone(), server_sent.clone());
                    spawn_local(async move {
                        if let Ok(v) = api::get_json::<serde_json::Value>(&url, Some(&token)).await
                            && let Some(sent) = v["SentSeconds"].as_f64()
                        {
                            server_sent.set(Some((sid, sent)));
                        }
                    });
                })
            });
            move || drop(interval)
        });
    }

    // Stop superseded or abandoned HLS transcode sessions on seek, quality change, or unmount
    {
        let token = props.auth.token.clone();
        let active_hls = use_native_hls && !is_direct;
        use_effect_with((active_hls, hls_session_id.clone()), move |(is_hls, sid)| {
            let is_hls = *is_hls;
            let sid = sid.clone();
            move || {
                if is_hls {
                    let url = format!("/Videos/ActiveEncodings?playSessionId={sid}");
                    spawn_local(async move {
                        let _ = api::delete_empty(&url, Some(&token)).await;
                    });
                }
            }
        });
    }

    // Show loading spinner and clear stale errors whenever a new stream URL or seek generation loads
    {
        let is_buffering = is_buffering.clone();
        let playback_error = playback_error.clone();
        let autoplay_blocked = autoplay_blocked.clone();
        let last_video_time = last_video_time.clone();
        let stream_started_ms = stream_started_ms.clone();
        use_effect_with((stream_url.clone(), *seek_generation), move |_| {
            *stream_started_ms.borrow_mut() = js_sys::Date::now();
            *last_video_time.borrow_mut() = 0.0;
            is_buffering.set(true);
            playback_error.set(None);
            autoplay_blocked.set(false);
            || ()
        });
    }

    // Start each new stream with play() as well as `autoplay`: when the browser refuses to start
    // before it has loaded any data (iOS can), no media event fires, and only play()'s rejection
    // tells us to offer Tap to Play.
    {
        let video_ref = video_ref.clone();
        let is_paused = is_paused.clone();
        let autoplay_blocked = autoplay_blocked.clone();
        let osd_visible = osd_visible.clone();
        use_effect_with((stream_url.clone(), *seek_generation), move |_| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                && v.paused()
                && let Ok(promise) = v.play()
            {
                spawn_local(async move {
                    if let Err(err) = wasm_bindgen_futures::JsFuture::from(promise).await
                        && is_play_refusal(&err)
                    {
                        is_paused.set(true);
                        autoplay_blocked.set(true);
                        osd_visible.set(true);
                    }
                });
            }
            || ()
        });
    }

    let active_subtitle = (*subtitle_idx).and_then(|idx| {
        subtitle_streams
            .iter()
            .find(|s| s.index == idx)
            .cloned()
    });

    let sub_fetch_url = active_subtitle.as_ref().zip(stream_token.as_deref()).map(|(sub, token)| {
        let start_ticks = if !whole_item && *base_offset > 1.0 {
            Some((*base_offset * 10_000_000.0) as i64)
        } else {
            None
        };
        subtitle_url(&props.item.id, sub.index, token, start_ticks)
    });

    {
        let sub_cues = sub_cues.clone();
        use_effect_with(sub_fetch_url.clone(), move |url_opt| {
            if let Some(url) = url_opt.clone() {
                spawn_local(async move {
                    if let Ok(resp) = gloo_net::http::Request::get(&url).send().await
                        && resp.ok()
                        && let Ok(text) = resp.text().await
                    {
                        sub_cues.set(parse_vtt_cues(&text));
                    } else {
                        sub_cues.set(Vec::new());
                    }
                });
            } else {
                sub_cues.set(Vec::new());
            }
            || ()
        });
    }

    // Reads what the element has loaded onto the seek bar: on `progress` (data arrived, the only
    // signal while paused), on `timeupdate` (Chrome grows `buffered` during a transcode without
    // `progress` events), and on `seeked`, `loadeddata` and `loadedmetadata`. No timers:
    // `use_state_eq` and the rounding render only changes the bar can show.
    let refresh_loaded = {
        let video_ref = video_ref.clone();
        let loaded = loaded.clone();
        let offset = element_time_offset(whole_item, *base_offset);
        let item_duration = *duration_secs;
        let generation = *seek_generation;
        Callback::from(move |()| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                // Direct play takes the file's own duration, as `on_timeupdate` does.
                let file_duration = v.duration();
                let duration = if is_direct && file_duration.is_finite() && file_duration > 0.0 {
                    file_duration
                } else {
                    item_duration
                };
                let fracs = loaded_fractions(&buffered_ranges(&v), offset, duration);
                loaded.set(LoadedBar { generation, fracs });
            }
        })
    };

    // The size the element decodes, for the playback info. `loadedmetadata` and `resize` tell
    // it, but Safari's own HLS can still report 0x0 at the first and may never send the second,
    // so the events of a playing element read it too: two integers, and no update when they
    // are the ones already known.
    let refresh_decoded_size = {
        let video_ref = video_ref.clone();
        let decoded_size = decoded_size.clone();
        let video_key = video_key.clone();
        Callback::from(move |_: ()| {
            let Some(v) = video_ref.cast::<HtmlVideoElement>() else {
                return;
            };
            let (width, height) = (v.video_width(), v.video_height());
            let known = (*decoded_size)
                .as_ref()
                .is_some_and(|d| d.width == width && d.height == height && d.video_key == video_key);
            if !known {
                decoded_size.set(Some(DecodedSize { video_key: video_key.clone(), width, height }));
            }
        })
    };

    let on_timeupdate = {
        let video_ref = video_ref.clone();
        let refresh_loaded = refresh_loaded.clone();
        let refresh_decoded_size = refresh_decoded_size.clone();
        let current_time = current_time.clone();
        let duration_secs = duration_secs.clone();
        let is_buffering = is_buffering.clone();
        let is_paused = is_paused.clone();
        let autoplay_blocked = autoplay_blocked.clone();
        let last_video_time = last_video_time.clone();
        let scrubbing_active = scrubbing_time.is_some();
        let buffering = *is_buffering;
        let base = *base_offset;
        Callback::from(move |_| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let t = v.current_time();
                let prev_t = *last_video_time.borrow();
                let paused = v.paused();
                let rs = v.ready_state();
                if buffering && should_clear_buffering_on_timeupdate(rs, paused, t, prev_t) {
                    is_buffering.set(false);
                }
                if !paused && t > prev_t + 0.01 {
                    is_paused.set(false);
                    autoplay_blocked.set(false);
                }
                *last_video_time.borrow_mut() = t;
                refresh_loaded.emit(());
                refresh_decoded_size.emit(());
                if scrubbing_active {
                    return;
                }
                if !is_direct && buffering && t < 0.05 {
                    return;
                }
                if is_direct {
                    let d = v.duration();
                    if d.is_finite() && d > 0.0 {
                        duration_secs.set(d);
                    }
                }
                current_time.set(element_time_offset(whole_item, base) + t);
            }
        })
    };

    // Loads a new stream URL (a new seek generation, so its item token is checked again) that
    // starts at `position`: seeks in a stream that isn't of the whole item, and restarts of a
    // failed stream of any kind. One of the whole item resumes there in `onloadedmetadata`.
    let restart_at = {
        let video_ref = video_ref.clone();
        let base_offset = base_offset.clone();
        let seek_generation = seek_generation.clone();
        let current_time = current_time.clone();
        let is_buffering = is_buffering.clone();
        Callback::from(move |position: f64| {
            // Immediately abort the previous HTTP stream before remounting <video>
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let _ = v.pause();
                let _ = v.remove_attribute("src");
                v.load();
            }
            current_time.set(position);
            is_buffering.set(true);
            base_offset.set(position);
            seek_generation.set(*seek_generation + 1);
        })
    };

    let seek_to = {
        let video_ref = video_ref.clone();
        let current_time = current_time.clone();
        let scrubbing_time = scrubbing_time.clone();
        let restart_at = restart_at.clone();
        let reporter = reporter.clone();
        let max_dur = *duration_secs;
        Callback::from(move |target: f64| {
            let clamped = target.clamp(0.0, if max_dur > 0.0 { max_dur } else { target.max(0.0) });
            scrubbing_time.set(None);
            reporter.report_seek(clamped);
            if whole_item {
                current_time.set(clamped);
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    v.set_current_time(clamped);
                }
            } else {
                restart_at.emit(clamped);
            }
        })
    };

    let toggle_play = {
        let video_ref = video_ref.clone();
        let is_paused = is_paused.clone();
        let autoplay_blocked = autoplay_blocked.clone();
        let playback_error = playback_error.clone();
        let auto_restart = auto_restart.clone();
        let restart_at = restart_at.clone();
        let position = *current_time;
        Callback::from(move |_| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                if v.paused() {
                    if auto_restart.borrow_mut().on_play(js_sys::Date::now()) {
                        // The stream failed while paused: resume at the current position with
                        // a new URL (a new play session, or a fresh token for direct play).
                        is_paused.set(false);
                        restart_at.emit(position);
                        return;
                    }
                    autoplay_blocked.set(false);
                    playback_error.set(None);
                    is_paused.set(false);
                    if let Ok(promise) = v.play() {
                        let is_paused = is_paused.clone();
                        let autoplay_blocked = autoplay_blocked.clone();
                        spawn_local(async move {
                            if let Err(err) = wasm_bindgen_futures::JsFuture::from(promise).await {
                                is_paused.set(true);
                                autoplay_blocked.set(is_play_refusal(&err));
                            }
                        });
                    }
                } else {
                    let _ = v.pause();
                    is_paused.set(true);
                }
            }
        })
    };

    // Fetch episodes once per item and retain only (id, label) for prev/next/first
    // instead of keeping & re-sorting the full series Vec on every 4Hz timeupdate.
    {
        let auth = props.auth.clone();
        let series_id = props.item.series_id.clone();
        let is_ep = props.item.item_type == "Episode";
        let current_item = props.item.clone();
        let episode_neighbors = episode_neighbors.clone();
        use_effect_with((props.item.id.clone(), series_id.clone()), move |_| {
            if is_ep && let Some(sid) = series_id {
                spawn_local(async move {
                    if let Ok(eps) = api::fetch_episodes(&auth, &sid, None).await {
                        let (prev, next, first) = resolve_episode_neighbors(&eps, &current_item);
                        episode_neighbors.set((
                            prev.map(|e| (e.id.clone(), episode_tooltip_label(&e))),
                            next.map(|e| (e.id.clone(), episode_tooltip_label(&e))),
                            first.map(|e| e.id),
                        ));
                    }
                });
            } else {
                episode_neighbors.set((None, None, None));
            }
            || ()
        });
    }

    let is_episode = props.item.item_type == "Episode";
    let (prev_episode, next_episode, first_episode) = (*episode_neighbors).clone();

    let jump_to_episode = {
        let video_ref = video_ref.clone();
        let reporter = reporter.clone();
        let on_switch_item = props.on_switch_item.clone();
        Callback::from(move |target_id: String| {
            reporter.stopped();
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let _ = v.pause();
                let _ = v.remove_attribute("src");
                v.load();
            }
            on_switch_item.emit(target_id);
        })
    };

    let user_prefs = crate::settings::load_user_prefs();
    let skip_back_secs = user_prefs.skip_back_secs.max(1) as f64;
    let skip_fwd_secs = user_prefs.skip_forward_secs.max(1) as f64;
    let auto_next = user_prefs.play_next_episode_auto;
    let sub_position = if user_prefs.subtitle_position.eq_ignore_ascii_case("Top") {
        "top"
    } else {
        "bottom"
    };

    let on_ended = {
        let seek_to = seek_to.clone();
        let video_ref = video_ref.clone();
        let rep = *repeat_mode;
        let next_ep_id = next_episode.as_ref().map(|(id, _)| id.clone());
        let first_ep_id = first_episode.clone();
        let current_id = props.item.id.clone();
        let jump_to_episode = jump_to_episode.clone();
        let reporter = reporter.clone();
        Callback::from(move |_| match rep {
            RepeatMode::RepeatOne => {
                seek_to.emit(0.0);
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    let _ = v.play();
                }
            }
            RepeatMode::None => {
                if auto_next && let Some(nid) = next_ep_id.clone() {
                    jump_to_episode.emit(nid);
                } else {
                    // Nothing follows: the player stays open, but plays nothing.
                    reporter.stopped();
                }
            }
            RepeatMode::RepeatAll => {
                if let Some(nid) = next_ep_id.clone() {
                    jump_to_episode.emit(nid);
                } else if let Some(fid) = first_ep_id.clone()
                    && fid != current_id
                {
                    jump_to_episode.emit(fid);
                } else {
                    seek_to.emit(0.0);
                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                        let _ = v.play();
                    }
                }
            }
        })
    };

    let on_scrubber_input = {
        let scrubbing_time = scrubbing_time.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_unchecked_into();
            if let Ok(val) = input.value().parse::<f64>() {
                scrubbing_time.set(Some(val));
            }
        })
    };

    let on_scrubber_change = {
        let seek_to = seek_to.clone();
        let scrubbing_time = scrubbing_time.clone();
        Callback::from(move |e: Event| {
            let input: HtmlInputElement = e.target_unchecked_into();
            if let Ok(val) = input.value().parse::<f64>() {
                scrubbing_time.set(None);
                seek_to.emit(val);
            } else {
                scrubbing_time.set(None);
            }
        })
    };

    // Touch shows the preview only while dragging, which `scrubbing_time` follows.
    let on_scrub_hover = {
        let scrub_hover = scrub_hover.clone();
        Callback::from(move |e: PointerEvent| {
            if e.pointer_type() == "touch" {
                return;
            }
            let over_scrubber = e
                .target_dyn_into::<HtmlInputElement>()
                .filter(|input| input.class_name().split_whitespace().any(|c| c == "jf-scrubber"));
            scrub_hover.set(over_scrubber.map(|input| {
                crate::trickplay::frac_at(f64::from(e.offset_x()), f64::from(input.offset_width()))
            }));
        })
    };
    let on_scrub_leave = {
        let scrub_hover = scrub_hover.clone();
        Callback::from(move |_: PointerEvent| scrub_hover.set(None))
    };

    let on_scrubber_blur = {
        let scrubbing_time = scrubbing_time.clone();
        Callback::from(move |_| {
            scrubbing_time.set(None);
        })
    };

    let on_skip_back = {
        let seek_to = seek_to.clone();
        let cur = *current_time;
        Callback::from(move |_| seek_to.emit((cur - skip_back_secs).max(0.0)))
    };

    let on_skip_fwd = {
        let seek_to = seek_to.clone();
        let cur = *current_time;
        Callback::from(move |_| seek_to.emit(cur + skip_fwd_secs))
    };

    let on_volume_input = {
        let video_ref = video_ref.clone();
        let volume = volume.clone();
        let muted = muted.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_unchecked_into();
            if let Ok(val) = input.value().parse::<f64>() {
                volume.set(val);
                muted.set(val <= 0.0);
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    v.set_volume(val);
                    v.set_muted(val <= 0.0);
                }
            }
        })
    };

    let on_toggle_mute = {
        let video_ref = video_ref.clone();
        let muted = muted.clone();
        Callback::from(move |_| {
            let next = !*muted;
            muted.set(next);
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                v.set_muted(next);
            }
        })
    };

    let on_toggle_fav = {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let is_fav = is_fav.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let item_id = item_id.clone();
            let cur = *is_fav;
            is_fav.set(!cur);
            spawn_local(async move {
                let _ = api::toggle_favorite(&auth, &item_id, cur).await;
            });
        })
    };

    let on_cast_click = {
        let video_ref = video_ref.clone();
        let cast_device = cast_device.clone();
        let cast_from_here = cast_from_here.clone();
        let cast_notice = cast_notice.clone();
        let is_paused = is_paused.clone();
        let item = props.item.clone();
        let auth = props.auth.clone();
        let cur_time = *current_time;
        let audio_sel = *audio_idx;
        let active_sub = active_subtitle.clone();
        let cc_quality = user_prefs.chromecast_quality.clone();
        Callback::from(move |_| {
            let video_ref = video_ref.clone();
            let cast_device = cast_device.clone();
            let cast_from_here = cast_from_here.clone();
            let cast_notice = cast_notice.clone();
            let is_paused = is_paused.clone();
            let item = item.clone();
            let auth = auth.clone();
            let active_sub = active_sub.clone();
            let cc_quality = cc_quality.clone();

            if cast_device.is_some() {
                crate::cast::stop_cast_session();
                cast_device.set(None);
                cast_notice.set(Some("Stopped casting".to_string()));
                return;
            }

            spawn_local(async move {
                if crate::cast::cast_button_visible() {
                    match crate::cast::request_cast_session_on_demand().await {
                        Ok(dev) => {
                            match load_item_on_cast(
                                &auth,
                                &item,
                                audio_sel,
                                crate::cast::chromecast_quality_params(&cc_quality),
                                active_sub.as_ref(),
                                cur_time,
                            )
                            .await
                            {
                                Ok(()) => {
                                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                        let _ = v.pause();
                                        is_paused.set(true);
                                    }
                                    cast_device.set(Some(dev.clone()));
                                    cast_from_here.set(true);
                                    cast_notice.set(Some(format!("Casting to {dev}")));
                                }
                                Err(err) => {
                                    cast_notice.set(Some(format!("Cast load failed: {err}")));
                                }
                            }
                        }
                        Err(crate::cast::CastSessionError::Unavailable) => {
                            if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                                && crate::cast::prompt_remote_playback(&v).await.is_ok()
                            {
                                cast_notice.set(Some("Casting via browser Remote Playback".to_string()));
                            }
                        }
                        Err(err) => {
                            if let Some(msg) = crate::cast::session_error_message(&err) {
                                cast_notice.set(Some(msg));
                            }
                        }
                    }
                } else if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    match crate::cast::prompt_remote_playback(&v).await {
                        Ok(()) => cast_notice.set(Some("Casting via browser Remote Playback".to_string())),
                        Err(_) => cast_notice.set(Some(
                            "Chromecast requires Chrome or Edge on the same network".to_string(),
                        )),
                    }
                }
            });
        })
    };

    let on_fullscreen = {
        let root_ref = root_ref.clone();
        let video_ref = video_ref.clone();
        Callback::from(move |_| {
            let doc = gloo_utils::document();
            let doc_js: wasm_bindgen::JsValue = doc.clone().into();
            let is_fs = doc.fullscreen_element().is_some()
                || js_sys::Reflect::get(
                    &doc_js,
                    &wasm_bindgen::JsValue::from_str("webkitFullscreenElement"),
                )
                .ok()
                .map(|v| !v.is_null() && !v.is_undefined())
                .unwrap_or(false);
            if is_fs {
                for exit_name in ["exitFullscreen", "webkitExitFullscreen"] {
                    if let Ok(fn_val) =
                        js_sys::Reflect::get(&doc_js, &wasm_bindgen::JsValue::from_str(exit_name))
                        && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                    {
                        let _ = func.call0(&doc_js);
                        return;
                    }
                }
                return;
            }

            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let v_js: wasm_bindgen::JsValue = v.into();
                let displaying = js_sys::Reflect::get(
                    &v_js,
                    &wasm_bindgen::JsValue::from_str("webkitDisplayingFullscreen"),
                )
                .ok()
                .and_then(|val| val.as_bool())
                .unwrap_or(false);
                if displaying {
                    if let Ok(fn_val) = js_sys::Reflect::get(
                        &v_js,
                        &wasm_bindgen::JsValue::from_str("webkitExitFullscreen"),
                    ) && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                    {
                        let _ = func.call0(&v_js);
                    }
                    return;
                }
            }

            let fs_enabled = js_sys::Reflect::get(
                &doc_js,
                &wasm_bindgen::JsValue::from_str("fullscreenEnabled"),
            )
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
            let webkit_fs_enabled = js_sys::Reflect::get(
                &doc_js,
                &wasm_bindgen::JsValue::from_str("webkitFullscreenEnabled"),
            )
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

            if fs_enabled
                && let Some(el) = root_ref.cast::<web_sys::Element>()
            {
                let el_js: wasm_bindgen::JsValue = el.into();
                if let Ok(fn_val) = js_sys::Reflect::get(
                    &el_js,
                    &wasm_bindgen::JsValue::from_str("requestFullscreen"),
                ) && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                    && let Ok(res) = func.call0(&el_js)
                {
                    if let Ok(promise) = res.dyn_into::<js_sys::Promise>() {
                        let video_ref_fb = video_ref.clone();
                        spawn_local(async move {
                            if wasm_bindgen_futures::JsFuture::from(promise).await.is_err() {
                                try_video_webkit_enter_fullscreen(&video_ref_fb);
                            }
                        });
                    }
                    return;
                }
            } else if webkit_fs_enabled
                && let Some(el) = root_ref.cast::<web_sys::Element>()
            {
                let el_js: wasm_bindgen::JsValue = el.into();
                if let Ok(fn_val) = js_sys::Reflect::get(
                    &el_js,
                    &wasm_bindgen::JsValue::from_str("webkitRequestFullscreen"),
                ) && let Ok(func) = fn_val.dyn_into::<js_sys::Function>()
                    && func.call0(&el_js).is_ok()
                {
                    return;
                }
            }

            // iPhone Safari / iOS WebKit: HTMLVideoElement.webkitEnterFullscreen()
            try_video_webkit_enter_fullscreen(&video_ref);
        })
    };

    let on_back = {
        let reporter = reporter.clone();
        let on_close = props.on_close.clone();
        let video_ref = video_ref.clone();
        let closing = closing.clone();
        Callback::from(move |_| {
            if closing.replace(true) {
                return;
            }
            reporter.stopped();
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let _ = v.pause();
                let _ = v.remove_attribute("src");
                v.load();
            }
            on_close.emit(());
        })
    };

    let header_title = match (&props.item.series_name, props.item.episode_code()) {
        (Some(series), Some(code)) => format!("{series} - {code} - {}", props.item.name),
        _ => props.item.name.clone(),
    };

    // What other devices ask for, done as by the player's own buttons.
    *on_command.borrow_mut() = Some({
        let video_ref = video_ref.clone();
        let is_paused = is_paused.clone();
        let reporter = reporter.clone();
        let toggle_play = toggle_play.clone();
        let seek_to = seek_to.clone();
        let on_back = on_back.clone();
        let closing = closing.clone();
        let on_taken_over = props.on_taken_over.clone();
        let title = header_title.clone();
        let jump_to_episode = jump_to_episode.clone();
        let next_ep_id = next_episode.as_ref().map(|(id, _)| id.clone());
        let prev_ep_id = prev_episode.as_ref().map(|(id, _)| id.clone());
        let cast_from_here = *cast_from_here;
        Callback::from(move |command: RemoteCommand| {
            let plays = video_ref.cast::<HtmlVideoElement>().is_some_and(|v| !v.paused());
            match command {
                RemoteCommand::Pause => {
                    // Also one that is still loading, and would start once it can.
                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                        let _ = v.pause();
                    }
                    is_paused.set(true);
                    reporter.answer_pause();
                }
                RemoteCommand::Unpause if plays => {}
                RemoteCommand::Unpause | RemoteCommand::PlayPause => toggle_play.emit(()),
                RemoteCommand::Seek(secs) => seek_to.emit(secs),
                RemoteCommand::Rewind => seek_to.emit(reporter.position() - skip_back_secs),
                RemoteCommand::FastForward => seek_to.emit(reporter.position() + skip_fwd_secs),
                RemoteCommand::Next => next_ep_id.iter().for_each(|id| jump_to_episode.emit(id.clone())),
                RemoteCommand::Previous => prev_ep_id.iter().for_each(|id| jump_to_episode.emit(id.clone())),
                RemoteCommand::Stop(taken_over_by) => {
                    // Not if the user is closing the player already.
                    if let Some(by) = taken_over_by.filter(|_| !closing.get()) {
                        on_taken_over.emit(TakenOver { title: title.clone(), by });
                    }
                    if cast_from_here {
                        crate::cast::stop_cast_session();
                    }
                    on_back.emit(());
                }
            }
        })
    });

    let on_keydown = {
        let toggle_play = toggle_play.clone();
        let on_skip_back = on_skip_back.clone();
        let on_skip_fwd = on_skip_fwd.clone();
        let on_toggle_mute = on_toggle_mute.clone();
        let on_fullscreen = on_fullscreen.clone();
        let on_back = on_back.clone();
        let open_menu = open_menu.clone();
        let osd_visible = osd_visible.clone();
        let activity_tick = activity_tick.clone();
        let prev_ep_id = prev_episode.as_ref().map(|(id, _)| id.clone());
        let next_ep_id = next_episode.as_ref().map(|(id, _)| id.clone());
        let jump_to_episode = jump_to_episode.clone();
        Callback::from(move |e: KeyboardEvent| {
            osd_visible.set(true);
            activity_tick.set(*activity_tick + 1);
            match e.key().as_str() {
                " " | "k" | "K" => {
                    e.prevent_default();
                    toggle_play.emit(());
                }
                "ArrowLeft" | "j" | "J" => {
                    e.prevent_default();
                    on_skip_back.emit(());
                }
                "ArrowRight" | "l" | "L" => {
                    e.prevent_default();
                    on_skip_fwd.emit(());
                }
                "N" => {
                    if let Some(nid) = next_ep_id.clone() {
                        e.prevent_default();
                        jump_to_episode.emit(nid);
                    }
                }
                "P" => {
                    if let Some(pid) = prev_ep_id.clone() {
                        e.prevent_default();
                        jump_to_episode.emit(pid);
                    }
                }
                "m" | "M" => {
                    e.prevent_default();
                    on_toggle_mute.emit(());
                }
                "f" | "F" => {
                    e.prevent_default();
                    on_fullscreen.emit(());
                }
                "Escape" => {
                    if *open_menu != OpenMenu::None {
                        open_menu.set(OpenMenu::None);
                    } else {
                        on_back.emit(());
                    }
                }
                _ => {}
            }
        })
    };

    let active_segment: Option<(MediaSegmentDto, &str)> = crate::skip_segment::active_segment(
        &media_segments,
        *current_time,
        |segment_type| match segment_type {
            "Intro" => user_prefs.segment_intro.as_str(),
            "Outro" => user_prefs.segment_outro.as_str(),
            "Recap" => user_prefs.segment_recap.as_str(),
            "Preview" => user_prefs.segment_preview.as_str(),
            "Commercial" => user_prefs.segment_commercial.as_str(),
            _ => "None",
        },
        |seg| skipped_segment_ids.contains(&seg.id) || dismissed_segment_ids.contains(&seg.id),
    )
    .map(|(seg, action)| (seg.clone(), action));

    let skip_segment_action = {
        let seek_to = seek_to.clone();
        let jump_to_episode = jump_to_episode.clone();
        let skipped_segment_ids = skipped_segment_ids.clone();
        let next_ep_id = next_episode.as_ref().map(|(id, _)| id.clone());
        let dur = *duration_secs;
        Callback::from(move |seg: MediaSegmentDto| {
            let mut next_skipped = (*skipped_segment_ids).clone();
            if !next_skipped.contains(&seg.id) {
                next_skipped.push(seg.id.clone());
                skipped_segment_ids.set(next_skipped);
            }
            let end_s = seg.end_secs();
            if seg.segment_type == "Outro"
                && dur > 0.0
                && end_s >= dur - 5.0
                && let Some(nid) = next_ep_id.clone()
            {
                jump_to_episode.emit(nid);
            } else {
                seek_to.emit(end_s);
            }
        })
    };

    // Auto-skip segments configured as "Auto Skip" (once per segment ID)
    {
        let active_auto = active_segment
            .as_ref()
            .filter(|(seg, act)| *act == "Auto Skip" && !skipped_segment_ids.contains(&seg.id))
            .map(|(seg, _)| seg.clone());
        let skip_segment_action = skip_segment_action.clone();
        use_effect_with(active_auto, move |maybe_seg| {
            if let Some(seg) = maybe_seg.clone() {
                skip_segment_action.emit(seg);
            }
            || ()
        });
    }

    let ask_skip_segment: Option<MediaSegmentDto> = active_segment
        .as_ref()
        .filter(|(seg, act)| {
            *act == "Ask To Skip"
                && !dismissed_segment_ids.contains(&seg.id)
                && !skipped_segment_ids.contains(&seg.id)
        })
        .map(|(seg, _)| seg.clone());

    // The Skip button went away under the pointer: it no longer keeps the OSD shown.
    {
        let skip_hovered = skip_hovered.clone();
        use_effect_with(ask_skip_segment.as_ref().map(|s| s.id.clone()), move |shown| {
            if shown.is_none() {
                skip_hovered.set(false);
            }
            || ()
        });
    }

    let displayed_time = resolve_displayed_time(*current_time, *scrubbing_time);
    let casting = playing_on_receiver(cast_device.is_some(), *cast_from_here, *is_paused);
    let sent = (*server_sent)
        .as_ref()
        .filter(|(sid, _)| *sid == hls_session_id && !casting)
        .map(|(_, secs)| *secs);
    let drawn_loaded = loaded_with_sent(
        loaded_for(&loaded, *seek_generation, casting),
        sent,
        element_time_offset(whole_item, *base_offset),
        *duration_secs,
    );
    let remaining = (*duration_secs - displayed_time).max(0.0);
    let trickplay_html = match (*trickplay).as_ref() {
        Some(tp) => {
            let duration = duration_secs.max(1.0);
            let preview = (*scrubbing_time)
                .map(|secs| (secs, secs / duration))
                .or_else(|| (*scrub_hover).map(|frac| (frac * duration, frac)));
            let token = props.auth.image_token.as_deref();
            let bubble = preview.map(|(secs, frac)| {
                let layout = crate::trickplay::measure(&scrub_row_ref);
                crate::trickplay::bubble(tp, secs, frac, format_hms(secs), layout, token)
            });
            html! {
                <>
                    { bubble.unwrap_or_default() }
                    { crate::trickplay::preload(tp, *current_time, token) }
                </>
            }
        }
        None => html! {},
    };
    let ends_at = format_ends_at(remaining);
    let osd_cls = if *osd_visible { "" } else { "jf-osd-hidden" };
    let root_osd_cls = if *osd_visible {
        "jf-osd-active"
    } else {
        "jf-osd-idle"
    };

    let is_settings_open = matches!(
        *open_menu,
        OpenMenu::SettingsMain
            | OpenMenu::SettingsAspect
            | OpenMenu::SettingsSpeed
            | OpenMenu::SettingsQuality
            | OpenMenu::SettingsRepeat
    );

    let sub_pos_cls = (sub_position == "top").then_some("jf-sub-top");

    html! {
        <div
            ref={root_ref}
            class={classes!("jf-player-root", root_osd_cls, sub_pos_cls)}
            tabindex="0"
            onkeydown={on_keydown}
            onmousemove={Callback::from({
                let osd_visible = osd_visible.clone();
                let activity_tick = activity_tick.clone();
                move |_| {
                    osd_visible.set(true);
                    activity_tick.set(*activity_tick + 1);
                }
            })}
            ontouchstart={Callback::from({
                let osd_visible = osd_visible.clone();
                let activity_tick = activity_tick.clone();
                move |_| {
                    osd_visible.set(true);
                    activity_tick.set(*activity_tick + 1);
                }
            })}
            onpointerdown={Callback::from({
                let osd_visible = osd_visible.clone();
                let activity_tick = activity_tick.clone();
                move |_| {
                    osd_visible.set(true);
                    activity_tick.set(*activity_tick + 1);
                }
            })}
        >
            <video
                ref={video_ref.clone()}
                key={video_key.clone()}
                class="jf-player-video"
                style={format!("object-fit:{};", aspect.css_object_fit())}
                src={stream_url}
                preload="auto"
                autoplay=true
                playsinline=true
                ontimeupdate={on_timeupdate}
                onended={on_ended}
                onresize={refresh_decoded_size.reform(|_: Event| ())}
                onloadedmetadata={Callback::from({
                    let video_ref = video_ref.clone();
                    let duration_secs = duration_secs.clone();
                    let refresh_loaded = refresh_loaded.clone();
                    let refresh_decoded_size = refresh_decoded_size.clone();
                    let base = *base_offset;
                    move |_| {
                        refresh_decoded_size.emit(());
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && whole_item
                        {
                            let d = v.duration();
                            if is_direct && d.is_finite() && d > 0.0 {
                                duration_secs.set(d);
                            }
                            if base > 0.5 && v.current_time() < 0.5 {
                                v.set_current_time(base);
                            }
                        }
                        refresh_loaded.emit(());
                    }
                })}
                onplay={Callback::from({
                    let is_paused = is_paused.clone();
                    let is_buffering = is_buffering.clone();
                    let autoplay_blocked = autoplay_blocked.clone();
                    let video_ref = video_ref.clone();
                    move |_| {
                        is_paused.set(false);
                        autoplay_blocked.set(false);
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.ready_state() >= 2
                        {
                            is_buffering.set(false);
                        }
                    }
                })}
                onpause={Callback::from({
                    let is_paused = is_paused.clone();
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    move |_| {
                        is_paused.set(true);
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.ready_state() >= 2
                        {
                            is_buffering.set(false);
                        }
                    }
                })}
                onloadstart={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    move |_| {
                        let ready = video_ref
                            .cast::<HtmlVideoElement>()
                            .map(|v| v.ready_state())
                            .unwrap_or(0);
                        if ready < 3 {
                            is_buffering.set(true);
                        }
                    }
                })}
                onloadeddata={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    let refresh_loaded = refresh_loaded.clone();
                    let refresh_decoded_size = refresh_decoded_size.clone();
                    move |_| {
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.ready_state() >= 2
                        {
                            is_buffering.set(false);
                        }
                        refresh_loaded.emit(());
                        // A player that knew no size at `loadedmetadata` and never starts.
                        refresh_decoded_size.emit(());
                    }
                })}
                onprogress={Callback::from({
                    let refresh_loaded = refresh_loaded.clone();
                    move |_| refresh_loaded.emit(())
                })}
                onwaiting={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    move |_| {
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.ready_state() < 3
                        {
                            is_buffering.set(true);
                        }
                    }
                })}
                onstalled={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    move |_| {
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && should_show_buffering_on_stall(v.ready_state(), v.paused())
                        {
                            is_buffering.set(true);
                        }
                    }
                })}
                onseeking={Callback::from({
                    let is_buffering = is_buffering.clone();
                    move |_| is_buffering.set(true)
                })}
                oncanplay={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let is_paused = is_paused.clone();
                    let autoplay_blocked = autoplay_blocked.clone();
                    let osd_visible = osd_visible.clone();
                    let video_ref = video_ref.clone();
                    let refresh_decoded_size = refresh_decoded_size.clone();
                    move |_| {
                        is_buffering.set(false);
                        refresh_decoded_size.emit(());
                        if !*is_paused
                            && let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.paused()
                            && let Ok(promise) = v.play()
                        {
                            let is_paused = is_paused.clone();
                            let autoplay_blocked = autoplay_blocked.clone();
                            let osd_visible = osd_visible.clone();
                            spawn_local(async move {
                                if let Err(err) = wasm_bindgen_futures::JsFuture::from(promise).await {
                                    is_paused.set(true);
                                    if is_play_refusal(&err) {
                                        // Safari / iOS blocked unmuted autoplay; surface center Play button
                                        autoplay_blocked.set(true);
                                        osd_visible.set(true);
                                    }
                                }
                            });
                        }
                    }
                })}
                oncanplaythrough={Callback::from({
                    let is_buffering = is_buffering.clone();
                    move |_| is_buffering.set(false)
                })}
                onplaying={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let is_paused = is_paused.clone();
                    let autoplay_blocked = autoplay_blocked.clone();
                    let playback_error = playback_error.clone();
                    let auto_restart = auto_restart.clone();
                    let refresh_decoded_size = refresh_decoded_size.clone();
                    move |_| {
                        is_buffering.set(false);
                        is_paused.set(false);
                        autoplay_blocked.set(false);
                        playback_error.set(None);
                        auto_restart.borrow_mut().played();
                        refresh_decoded_size.emit(());
                    }
                })}
                onseeked={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let video_ref = video_ref.clone();
                    let refresh_loaded = refresh_loaded.clone();
                    move |_| {
                        if let Some(v) = video_ref.cast::<HtmlVideoElement>()
                            && v.ready_state() >= 3
                        {
                            is_buffering.set(false);
                        }
                        refresh_loaded.emit(());
                    }
                })}
                onerror={Callback::from({
                    let is_buffering = is_buffering.clone();
                    let is_paused = is_paused.clone();
                    let osd_visible = osd_visible.clone();
                    let playback_error = playback_error.clone();
                    let video_ref = video_ref.clone();
                    let auto_restart = auto_restart.clone();
                    let restart_at = restart_at.clone();
                    let stream_started_ms = stream_started_ms.clone();
                    let auth = props.auth.clone();
                    let position = *current_time;
                    // The user's pause, not the element's: an element that has not started
                    // yet is paused too.
                    let user_paused = *is_paused;
                    let direct_play_failed = direct_play_failed.clone();
                    let direct_play_failed_before = *direct_play_failed;
                    move |_| {
                        let error = video_ref.cast::<HtmlVideoElement>().and_then(|v| v.error());
                        if error
                            .as_ref()
                            .is_some_and(|e| direct_play_fallback(is_direct, e.code(), direct_play_failed_before))
                        {
                            // The browser accepted the file but cannot play it: remux or
                            // transcode it from here instead of showing an error.
                            direct_play_failed.set(true);
                            restart_at.emit(position);
                            return;
                        }
                        let restartable = error
                            .as_ref()
                            .is_some_and(|e| is_restartable_stream_error(e.code(), is_direct));
                        let action = auto_restart.borrow_mut().on_error(
                            restartable,
                            user_paused,
                            js_sys::Date::now(),
                        );
                        match action {
                            // The server may have stopped this transcode session, or the
                            // direct-play URL's token expired: resume at the current position
                            // with a new URL.
                            ErrorAction::Restart => {
                                restart_at.emit(position);
                                return;
                            }
                            // Stay paused, without an error card; Play restarts the stream.
                            ErrorAction::RestartOnPlay => {
                                is_buffering.set(false);
                                osd_visible.set(true);
                                return;
                            }
                            ErrorAction::ShowError => {}
                        }
                        is_paused.set(true);
                        osd_visible.set(true);
                        let msg = error
                            .map(|e| {
                                let label = match e.code() {
                                    1 => "Playback aborted",
                                    2 => "Network error while loading video",
                                    3 => "Video decode error",
                                    4 => "Video format or stream not supported",
                                    _ => "Playback error",
                                };
                                let detail = e.message();
                                if detail.is_empty() {
                                    label.to_string()
                                } else {
                                    format!("{label}: {detail}")
                                }
                            })
                            .unwrap_or_else(|| "Unable to play this video stream".to_string());
                        if is_direct {
                            is_buffering.set(false);
                            playback_error.set(Some(msg));
                            return;
                        }
                        // The element cannot read the status of a transcode the server refused
                        // (a 503 surfaces as an unsupported source): ask the server whether a
                        // limit refused this stream, with the spinner on meanwhile.
                        is_buffering.set(true);
                        let started = *stream_started_ms.borrow();
                        let auth = auth.clone();
                        let stream_started_ms = stream_started_ms.clone();
                        let is_buffering = is_buffering.clone();
                        let playback_error = playback_error.clone();
                        spawn_local(async move {
                            let refusal = api::fetch_transcode_limits(&auth)
                                .await
                                .ok()
                                .and_then(|limits| limits.last_refusal);
                            // Another stream started meanwhile, with errors of its own.
                            if *stream_started_ms.borrow() != started {
                                return;
                            }
                            let msg = match refusal {
                                Some(r)
                                    if refusal_explains_failure(
                                        r.seconds_ago,
                                        js_sys::Date::now() - started,
                                    ) =>
                                {
                                    transcode_limit_message(&r.limit, r.max)
                                }
                                _ => msg,
                            };
                            is_buffering.set(false);
                            playback_error.set(Some(msg));
                        });
                    }
                })}
                onclick={Callback::from({
                    let toggle_play = toggle_play.clone();
                    let open_menu = open_menu.clone();
                    let osd_visible = osd_visible.clone();
                    let activity_tick = activity_tick.clone();
                    move |_| {
                        if *open_menu != OpenMenu::None {
                            open_menu.set(OpenMenu::None);
                        } else if !*osd_visible {
                            osd_visible.set(true);
                            activity_tick.set(*activity_tick + 1);
                        } else {
                            toggle_play.emit(());
                        }
                    }
                })}
            />

            {
                if active_subtitle.is_some() && !sub_cues.is_empty() {
                    let stream_time =
                        (*current_time - element_time_offset(whole_item, *base_offset)).max(0.0);
                    let cue_t = stream_time - *sub_offset_secs;
                    let active_texts: Vec<&str> = sub_cues
                        .iter()
                        .filter(|c| c.start <= cue_t && cue_t <= c.end)
                        .map(|c| c.text.as_str())
                        .collect();
                    if !active_texts.is_empty() {
                        let cue_size = crate::settings::compute_cue_size_css(&user_prefs);
                        let cue_weight = if user_prefs.subtitle_text_weight == "Bold" {
                            "700"
                        } else {
                            "400"
                        };
                        let cue_font = match user_prefs.subtitle_font.as_str() {
                            "Sans-serif" => "Arial, Helvetica, sans-serif",
                            "Serif" => "Georgia, 'Times New Roman', serif",
                            "Monospace" | "Typewriter" => "'Courier New', Courier, monospace",
                            _ => "'Noto Sans', -apple-system, BlinkMacSystemFont, sans-serif",
                        };
                        let cue_shadow = match user_prefs.subtitle_drop_shadow.as_str() {
                            "None" => "none",
                            "Raised" => "0 -1px 2px rgba(0,0,0,0.9), 0 2px 3px rgba(0,0,0,0.95)",
                            "Depressed" => "0 1px 1px rgba(255,255,255,0.25), 0 -1px 2px rgba(0,0,0,0.95)",
                            "Uniform" => "-1px -1px 0 #000, 1px -1px 0 #000, -1px 1px 0 #000, 1px 1px 0 #000",
                            _ => "0 2px 4px rgba(0,0,0,0.9)",
                        };
                        let cue_color = if user_prefs.subtitle_text_color.len() == 7
                            && user_prefs.subtitle_text_color.starts_with('#')
                            && user_prefs.subtitle_text_color[1..]
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit())
                        {
                            user_prefs.subtitle_text_color.as_str()
                        } else {
                            "#ffffff"
                        };
                        let cue_style = format!(
                            "font-size:{cue_size};font-weight:{cue_weight};font-family:{cue_font};color:{cue_color};text-shadow:{cue_shadow};"
                        );
                        html! {
                            <div class={classes!(
                                "jf-sub-overlay",
                                (sub_position == "top").then_some("jf-sub-top"),
                                (*osd_visible).then_some("jf-sub-osd-visible")
                            )}>
                                {
                                    for active_texts.into_iter().map(|txt| {
                                        html! {
                                            <div class="jf-sub-cue" style={cue_style.clone()}>
                                                {
                                                    for txt.lines().enumerate().map(|(li, line)| {
                                                        html! {
                                                            <>
                                                                if li > 0 { <br /> }
                                                                {line}
                                                            </>
                                                        }
                                                    })
                                                }
                                            </div>
                                        }
                                    })
                                }
                            </div>
                        }
                                    } else {
                                        html! {}
                                    }
                                } else {
                                    html! {}
                                }
                            }

            {
                if let Some(msg) = (*cast_notice).clone() {
                    let cast_notice = cast_notice.clone();
                    let cast_device = cast_device.clone();
                    let is_active = cast_device.is_some();
                    html! {
                        <div class="jf-cast-banner">
                            {icons::cast_connected(18)}
                            <span>{msg}</span>
                            if is_active {
                                <button
                                    class="jf-cast-stop-btn"
                                    onclick={Callback::from(move |e: MouseEvent| {
                                        e.stop_propagation();
                                        crate::cast::stop_cast_session();
                                        cast_device.set(None);
                                        cast_notice.set(None);
                                    })}
                                >{"Stop Casting"}</button>
                            } else {
                                <button
                                    class="jf-cast-stop-btn"
                                    onclick={Callback::from(move |e: MouseEvent| {
                                        e.stop_propagation();
                                        cast_notice.set(None);
                                    })}
                                >{"×"}</button>
                            }
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            {
                if let Some(seg) = ask_skip_segment {
                    let seg_for_skip = seg.clone();
                    let seg_id_dismiss = seg.id.clone();
                    let skip_cb = skip_segment_action.clone();
                    let dismissed = dismissed_segment_ids.clone();
                    let is_next_ep = seg.segment_type == "Outro"
                        && *duration_secs > 0.0
                        && seg.end_secs() >= *duration_secs - 5.0
                        && next_episode.is_some();
                    let label = if is_next_ep {
                        "Next Episode".to_string()
                    } else {
                        format!("Skip {}", seg.segment_type)
                    };
                    let skip_hovered = skip_hovered.clone();
                    html! {
                        <SkipSegmentButton
                            label={label}
                            on_skip={Callback::from(move |()| skip_cb.emit(seg_for_skip.clone()))}
                            on_dismiss={Callback::from(move |()| {
                                let mut next = (*dismissed).clone();
                                if !next.contains(&seg_id_dismiss) {
                                    next.push(seg_id_dismiss.clone());
                                    dismissed.set(next);
                                }
                            })}
                            on_hover={Callback::from(move |inside: bool| skip_hovered.set(inside))}
                        />
                    }
                } else {
                    html! {}
                }
            }

            {
                match center_overlay(
                    playback_error.is_some(),
                    *autoplay_blocked,
                    *is_paused,
                    *is_buffering,
                ) {
                    CenterOverlay::Error => {
                        let err_msg = (*playback_error).clone().unwrap_or_default();
                        let playback_error = playback_error.clone();
                        let restart_at = restart_at.clone();
                        let position = *current_time;
                        html! {
                            <div class="jf-player-error-wrap" role="alert">
                                <div class="jf-player-error-card">
                                    <div class="jf-player-error-title">{"Playback failed"}</div>
                                    <div class="jf-player-error-msg">{err_msg}</div>
                                    <button
                                        type="button"
                                        class="jf-player-error-retry"
                                        onclick={Callback::from(move |e: MouseEvent| {
                                            e.stop_propagation();
                                            playback_error.set(None);
                                            // At the current position, not where playback began.
                                            restart_at.emit(position);
                                        })}
                                    >{"Retry"}</button>
                                </div>
                            </div>
                        }
                    }
                    CenterOverlay::TapToPlay => {
                        let toggle_play = toggle_play.clone();
                        html! {
                            <div class="jf-player-center-play-wrap">
                                <button
                                    type="button"
                                    class="jf-player-center-play-btn"
                                    aria-label="Tap to Play"
                                    onclick={Callback::from(move |e: MouseEvent| {
                                        e.stop_propagation();
                                        toggle_play.emit(());
                                    })}
                                >
                                    {icons::play_arrow(44)}
                                </button>
                            </div>
                        }
                    }
                    CenterOverlay::Spinner => html! {
                        <div class="jf-player-spinner-wrap" role="status" aria-label="Loading stream">
                            <div class="jf-player-spinner" />
                        </div>
                    },
                    CenterOverlay::Nothing => html! {},
                }
            }

            <div class={classes!("jf-osd-top", osd_cls)}>
                <button
                    type="button"
                    class="jf-osd-title-btn"
                    aria-label="Back"
                    onclick={Callback::from({
                        let on_back = on_back.clone();
                        move |e: MouseEvent| {
                            e.prevent_default();
                            e.stop_propagation();
                            on_back.emit(());
                        }
                    })}
                >
                    {icons::arrow_back(22)}
                    <span>{header_title}</span>
                </button>
            </div>

            // Top-center floating Subtitle Offset bar (official Jellyfin OSD)
            {
                if *show_sub_offset {
                    let sub_offset_secs_cb = sub_offset_secs.clone();
                    let show_sub_offset_cb = show_sub_offset.clone();
                    html! {
                        <div class="jf-sub-offset-bar">
                            <div class="jf-sub-offset-head">
                                <span style="width:20px;" />
                                <span>{format_offset(*sub_offset_secs)}</span>
                                <button
                                    title="Close Subtitle Offset"
                                    onclick={Callback::from(move |_| show_sub_offset_cb.set(false))}
                                >{"✕"}</button>
                            </div>
                            <input
                                type="range"
                                class="jf-range"
                                style="width:100%;"
                                min="-30"
                                max="30"
                                step="0.5"
                                value={format!("{:.1}", *sub_offset_secs)}
                                oninput={Callback::from(move |e: InputEvent| {
                                    let i: HtmlInputElement = e.target_unchecked_into();
                                    if let Ok(v) = i.value().parse::<f64>() {
                                        sub_offset_secs_cb.set(v);
                                    }
                                })}
                            />
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            // Top-left floating Playback Info overlay (official Jellyfin OSD)
            {
                if *show_playback_info {
                    let show_playback_info_cb = show_playback_info.clone();
                    let play_method = if is_direct {
                        "Direct Play"
                    } else if *quality == QualityPreset::Auto {
                        "Direct streaming (Remux / AAC)"
                    } else {
                        "Transcoding"
                    };
                    let stream_type = if is_direct {
                        "Direct (http)"
                    } else if use_native_hls {
                        "HLS (m3u8)"
                    } else {
                        "fMP4 (http)"
                    };
                    let vid_res = video_stream
                        .as_ref()
                        .and_then(|v| match (v.width, v.height) {
                            (Some(w), Some(h)) => Some(format!("{w}x{h}")),
                            _ => None,
                        })
                        .unwrap_or_else(|| "Unknown".to_string());
                    let resolution_line = video_resolution_label(
                        decoded_size_for((*decoded_size).as_ref(), &video_key),
                        video_stream.as_ref().and_then(|v| v.width.zip(v.height)),
                    );
                    let vid_codec = video_stream
                        .as_ref()
                        .and_then(|v| v.codec.clone())
                        .unwrap_or_else(|| "Unknown".to_string())
                        .to_uppercase();
                    let aud_desc = audio_streams
                        .first()
                        .map(|a| a.label())
                        .unwrap_or_else(|| "None".to_string());
                    let container = props
                        .item
                        .container
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string());
                    html! {
                        <div class="jf-playback-info-box">
                            <div class="jf-playback-info-head">
                                <span>{"Playback Info"}</span>
                                <button
                                    title="Close Playback Info"
                                    onclick={Callback::from(move |_| show_playback_info_cb.set(false))}
                                >{"✕"}</button>
                            </div>
                            <div>{format!("Player: Html Video Player ({play_method})")}</div>
                            <div>{format!("Stream type: {stream_type}")}</div>
                            if !casting {
                                <div>{format!(
                                    "Loaded ahead: {:.0} s",
                                    loaded_ahead_secs(&drawn_loaded, *current_time, *duration_secs)
                                )}</div>
                                // On a receiver the element here does not show the picture.
                                <div>{resolution_line}</div>
                            }
                            <div>{format!("Quality: {}", quality.summary_label())}</div>
                            <div>{format!("Aspect ratio: {}", aspect.label())}</div>
                            <div>{format!("Subtitle offset: {}", format_offset(*sub_offset_secs))}</div>

                            <div class="jf-playback-info-sec">{"Direct Streaming Info"}</div>
                            <div>{format!("Target codecs: H264 ({}), AAC", if *quality == QualityPreset::Auto { "direct" } else { "transcode" })}</div>

                            <div class="jf-playback-info-sec">{"Original Media Info"}</div>
                            <div>{format!("Container: {container}")}</div>
                            <div>{format!("Video codec: {vid_codec} ({vid_res})")}</div>
                            <div>{format!("Audio: {aud_desc}")}</div>
                            <div>{format!("Subtitles: {} tracks", subtitle_streams.len())}</div>
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            {
                match *open_menu {
                    OpenMenu::Subtitles => html! {
                        <div class="jf-popover">
                            <button
                                class="jf-check-item"
                                onclick={Callback::from({
                                    let subtitle_idx = subtitle_idx.clone();
                                    let open_menu = open_menu.clone();
                                    move |_| {
                                        subtitle_idx.set(None);
                                        open_menu.set(OpenMenu::None);
                                    }
                                })}
                            >
                                <span>{ if subtitle_idx.is_none() { icons::check(17) } else { html! {} } }</span>
                                <span>{"Off"}</span>
                            </button>
                            {
                                for subtitle_streams.iter().map(|s| {
                                    let idx = s.index;
                                    let selected = *subtitle_idx == Some(idx);
                                    let subtitle_idx = subtitle_idx.clone();
                                    let open_menu = open_menu.clone();
                                    html! {
                                        <button
                                            class="jf-check-item"
                                            onclick={Callback::from(move |_| {
                                                subtitle_idx.set(Some(idx));
                                                open_menu.set(OpenMenu::None);
                                            })}
                                        >
                                            <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                            <span>{s.label()}</span>
                                        </button>
                                    }
                                })
                            }
                        </div>
                    },
                    OpenMenu::Audio => html! {
                        <div class="jf-popover">
                            {
                                for audio_streams.iter().map(|a| {
                                    let idx = a.index;
                                    let selected = *audio_idx == Some(idx)
                                        || (audio_idx.is_none() && default_audio_idx == Some(idx));
                                    let audio_idx = audio_idx.clone();
                                    let video_ref = video_ref.clone();
                                    let base_offset = base_offset.clone();
                                    let seek_generation = seek_generation.clone();
                                    let is_buffering = is_buffering.clone();
                                    let cur = *current_time;
                                    let open_menu = open_menu.clone();
                                    html! {
                                        <button
                                            class="jf-check-item"
                                            onclick={Callback::from(move |_| {
                                                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                                    let _ = v.pause();
                                                    let _ = v.remove_attribute("src");
                                                    v.load();
                                                }
                                                is_buffering.set(true);
                                                audio_idx.set(Some(idx));
                                                base_offset.set(cur);
                                                seek_generation.set(*seek_generation + 1);
                                                open_menu.set(OpenMenu::None);
                                            })}
                                        >
                                            <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                            <span>{a.label()}</span>
                                        </button>
                                    }
                                })
                            }
                        </div>
                    },
                    OpenMenu::SettingsMain => html! {
                        <div class="jf-popover">
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let open_menu = open_menu.clone();
                                    move |_| open_menu.set(OpenMenu::SettingsAspect)
                                })}
                            >
                                <span>{"Aspect Ratio"}</span>
                                <span class="jf-settings-val">{aspect.label()}</span>
                            </button>
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let open_menu = open_menu.clone();
                                    move |_| open_menu.set(OpenMenu::SettingsSpeed)
                                })}
                            >
                                <span>{"Playback Speed"}</span>
                                <span class="jf-settings-val">{format_speed(*playback_rate)}</span>
                            </button>
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let open_menu = open_menu.clone();
                                    move |_| open_menu.set(OpenMenu::SettingsQuality)
                                })}
                            >
                                <span>{"Quality"}</span>
                                <span class="jf-settings-val">{quality.summary_label()}</span>
                            </button>
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let open_menu = open_menu.clone();
                                    move |_| open_menu.set(OpenMenu::SettingsRepeat)
                                })}
                            >
                                <span>{"Repeat Mode"}</span>
                                <span class="jf-settings-val">{repeat_mode.label()}</span>
                            </button>
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let show_sub_offset = show_sub_offset.clone();
                                    let open_menu = open_menu.clone();
                                    move |_| {
                                        show_sub_offset.set(!*show_sub_offset);
                                        open_menu.set(OpenMenu::None);
                                    }
                                })}
                            >
                                <span>{"Subtitle Offset"}</span>
                                <span class="jf-settings-val">{if sub_offset_secs.abs() > 0.05 { format_offset(*sub_offset_secs) } else { String::new() }}</span>
                            </button>
                            <button
                                class="jf-popover-item"
                                onclick={Callback::from({
                                    let show_playback_info = show_playback_info.clone();
                                    let open_menu = open_menu.clone();
                                    move |_| {
                                        show_playback_info.set(!*show_playback_info);
                                        open_menu.set(OpenMenu::None);
                                    }
                                })}
                            >
                                <span>{"Playback Info"}</span>
                            </button>
                        </div>
                    },
                    OpenMenu::SettingsAspect => {
                        let opts = [AspectRatio::Auto, AspectRatio::Zoom, AspectRatio::Stretch];
                        html! {
                            <div class="jf-popover" style="min-width:190px;">
                                {
                                    for opts.iter().map(|&opt| {
                                        let selected = *aspect == opt;
                                        let aspect_st = aspect.clone();
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class="jf-check-item"
                                                onclick={Callback::from(move |_| {
                                                    aspect_st.set(opt);
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                                <span>{opt.label()}</span>
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        }
                    }
                    OpenMenu::SettingsSpeed => {
                        let speeds = [0.5_f64, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 3.5, 4.0];
                        html! {
                            <div class="jf-popover" style="min-width:170px;">
                                {
                                    for speeds.iter().map(|&sp| {
                                        let selected = (*playback_rate - sp).abs() < 0.01;
                                        let playback_rate = playback_rate.clone();
                                        let video_ref = video_ref.clone();
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class="jf-check-item"
                                                onclick={Callback::from(move |_| {
                                                    playback_rate.set(sp);
                                                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                                        v.set_playback_rate(sp);
                                                    }
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                                <span>{format_speed(sp)}</span>
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        }
                    }
                    OpenMenu::SettingsQuality => {
                        let presets = [
                            QualityPreset::Auto,
                            QualityPreset::Mbps8,
                            QualityPreset::Mbps6,
                            QualityPreset::Mbps4,
                            QualityPreset::Mbps3,
                            QualityPreset::Mbps1_5,
                            QualityPreset::Kbps720,
                            QualityPreset::Kbps420,
                        ];
                        html! {
                            <div class="jf-popover" style="min-width:190px;">
                                {
                                    for presets.iter().map(|&q| {
                                        let selected = *quality == q;
                                        let quality_st = quality.clone();
                                        let video_ref = video_ref.clone();
                                        let base_offset = base_offset.clone();
                                        let seek_generation = seek_generation.clone();
                                        let is_buffering = is_buffering.clone();
                                        let cur = *current_time;
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class="jf-check-item"
                                                onclick={Callback::from(move |_| {
                                                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                                        let _ = v.pause();
                                                        let _ = v.remove_attribute("src");
                                                        v.load();
                                                    }
                                                    is_buffering.set(true);
                                                    quality_st.set(q);
                                                    base_offset.set(cur);
                                                    seek_generation.set(*seek_generation + 1);
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                                <span>{q.label()}</span>
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        }
                    }
                    OpenMenu::SettingsRepeat => {
                        let modes = [RepeatMode::RepeatAll, RepeatMode::RepeatOne, RepeatMode::None];
                        html! {
                            <div class="jf-popover" style="min-width:190px;">
                                {
                                    for modes.iter().map(|&rm| {
                                        let selected = *repeat_mode == rm;
                                        let repeat_mode_st = repeat_mode.clone();
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class="jf-check-item"
                                                onclick={Callback::from(move |_| {
                                                    repeat_mode_st.set(rm);
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{ if selected { icons::check(17) } else { html! {} } }</span>
                                                <span>{rm.label()}</span>
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        }
                    }
                    OpenMenu::None => html! {},
                }
            }

            <div
                class={classes!("jf-osd-bottom", osd_cls)}
                onmouseenter={Callback::from({
                    let osd_hovered = osd_hovered.clone();
                    move |_| osd_hovered.set(true)
                })}
                onmouseleave={Callback::from({
                    let osd_hovered = osd_hovered.clone();
                    move |_| osd_hovered.set(false)
                })}
            >
                <div class="jf-scrubber-row" ref={scrub_row_ref.clone()} onpointermove={on_scrub_hover} onpointerleave={on_scrub_leave}>
                    <span class="jf-time-label">{format_hms(displayed_time)}</span>
                    <input
                        type="range"
                        class="jf-range jf-scrubber"
                        min="0"
                        max={duration_secs.max(1.0).to_string()}
                        step="any"
                        value={displayed_time.to_string()}
                        style={format!(
                            "--jf-range-frac:{:.5};--jf-range-loaded:{};",
                            (displayed_time / duration_secs.max(1.0)).clamp(0.0, 1.0),
                            loaded_gradient_css(&drawn_loaded)
                        )}
                        oninput={on_scrubber_input}
                        onchange={on_scrubber_change}
                        onblur={on_scrubber_blur}
                    />
                    <span class="jf-time-label right">{format!("-{}", format_hms(remaining))}</span>
                    {trickplay_html}
                </div>
                <div class="jf-controls-row">
                    <div class="jf-controls-group jf-controls-primary">
                        {
                            if let Some((pid, label)) = prev_episode.clone() {
                                let title = format!("Previous: {label} (Shift+P)");
                                let jump_to_episode = jump_to_episode.clone();
                                html! {
                                    <button
                                        class="jf-osd-btn"
                                        title={title}
                                        aria-label="Previous Episode"
                                        onclick={Callback::from(move |_| jump_to_episode.emit(pid.clone()))}
                                    >{icons::skip_previous(22)}</button>
                                }
                            } else if is_episode {
                                html! {
                                    <button
                                        class="jf-osd-btn"
                                        title="No previous episode"
                                        aria-label="Previous Episode"
                                        disabled=true
                                    >{icons::skip_previous(22)}</button>
                                }
                            } else {
                                html! {
                                    <button
                                        class="jf-osd-btn"
                                        title="Restart"
                                        aria-label="Restart"
                                        onclick={Callback::from({
                                            let seek_to = seek_to.clone();
                                            move |_| seek_to.emit(0.0)
                                        })}
                                    >{icons::skip_previous(22)}</button>
                                }
                            }
                        }
                        <button class="jf-osd-btn" title="Rewind 10s (J)" aria-label="Rewind" onclick={Callback::from({
                            let on_skip_back = on_skip_back.clone();
                            move |_| on_skip_back.emit(())
                        })}>{icons::fast_rewind(22)}</button>
                        <button class="jf-osd-btn jf-osd-play-btn" title="Play / Pause (Space)" aria-label="Play or Pause" onclick={Callback::from({
                            let toggle_play = toggle_play.clone();
                            move |_| toggle_play.emit(())
                        })}>
                            { if *is_paused { icons::play_arrow(26) } else { icons::pause(26) } }
                        </button>
                        <button class="jf-osd-btn" title="Fast Forward 30s (L)" aria-label="Fast Forward" onclick={Callback::from({
                            let on_skip_fwd = on_skip_fwd.clone();
                            move |_| on_skip_fwd.emit(())
                        })}>{icons::fast_forward(22)}</button>
                        {
                            if is_episode {
                                if let Some((nid, label)) = next_episode.clone() {
                                    let title = format!("Next: {label} (Shift+N)");
                                    let jump_to_episode = jump_to_episode.clone();
                                    html! {
                                        <button
                                            class="jf-osd-btn"
                                            title={title}
                                            aria-label="Next Episode"
                                            onclick={Callback::from(move |_| jump_to_episode.emit(nid.clone()))}
                                        >{icons::skip_next(22)}</button>
                                    }
                                } else {
                                    html! {
                                        <button
                                            class="jf-osd-btn"
                                            title="No next episode"
                                            aria-label="Next Episode"
                                            disabled=true
                                        >{icons::skip_next(22)}</button>
                                    }
                                }
                            } else {
                                html! {}
                            }
                        }
                        {
                            if let Some(txt) = ends_at {
                                html! { <span class="jf-ends-at">{txt}</span> }
                            } else {
                                html! {}
                            }
                        }
                    </div>
                    <div class="jf-controls-group jf-controls-secondary">
                        <button
                            class={classes!("jf-osd-btn", (*is_fav).then_some("fav"))}
                            title="Favorite"
                            aria-label="Favorite"
                            onclick={on_toggle_fav}
                        >{icons::favorite(20)}</button>
                        {
                            if !subtitle_streams.is_empty() {
                                html! {
                                    <button
                                        class={classes!("jf-osd-btn", (subtitle_idx.is_some() || *open_menu == OpenMenu::Subtitles).then_some("active"))}
                                        title="Subtitles"
                                        aria-label="Subtitles"
                                        onclick={Callback::from({
                                            let open_menu = open_menu.clone();
                                            move |_| open_menu.set(if *open_menu == OpenMenu::Subtitles { OpenMenu::None } else { OpenMenu::Subtitles })
                                        })}
                                    >{icons::closed_caption(22)}</button>
                                }
                            } else {
                                html! {}
                            }
                        }
                        {
                            if !audio_streams.is_empty() {
                                html! {
                                    <button
                                        class={classes!("jf-osd-btn", (*open_menu == OpenMenu::Audio).then_some("active"))}
                                        title="Audio Track"
                                        aria-label="Audio Track"
                                        onclick={Callback::from({
                                            let open_menu = open_menu.clone();
                                            move |_| open_menu.set(if *open_menu == OpenMenu::Audio { OpenMenu::None } else { OpenMenu::Audio })
                                        })}
                                    >{icons::audiotrack(22)}</button>
                                }
                            } else {
                                html! {}
                            }
                        }
                        <button class="jf-osd-btn" title="Mute (M)" aria-label="Mute" onclick={Callback::from({
                            let on_toggle_mute = on_toggle_mute.clone();
                            move |_| on_toggle_mute.emit(())
                        })}>
                            { if *muted || *volume <= 0.0 { icons::volume_off(22) } else { icons::volume_up(22) } }
                        </button>
                        <input
                            type="range"
                            class="jf-range jf-vol-slider"
                            min="0"
                            max="1"
                            step="0.05"
                            value={if *muted { "0".to_string() } else { volume.to_string() }}
                            style={format!(
                                "--jf-range-frac:{:.3};",
                                if *muted { 0.0 } else { volume.clamp(0.0, 1.0) }
                            )}
                            oninput={on_volume_input}
                        />
                        <button
                            class={classes!("jf-osd-btn", cast_device.is_some().then_some("active"))}
                            title={(*cast_device).as_ref().map(|d| format!("Casting to {d} (click to stop)")).unwrap_or_else(|| "Cast to Chromecast".to_string())}
                            aria-label="Cast"
                            onclick={on_cast_click}
                        >{if cast_device.is_some() { icons::cast_connected(20) } else { icons::cast(20) }}</button>
                        <button
                            class={classes!("jf-osd-btn", is_settings_open.then_some("active"))}
                            title="Settings"
                            aria-label="Settings"
                            onclick={Callback::from({
                                let open_menu = open_menu.clone();
                                move |_| open_menu.set(if is_settings_open { OpenMenu::None } else { OpenMenu::SettingsMain })
                            })}
                        >{icons::settings(20)}</button>
                        <button class="jf-osd-btn jf-osd-fullscreen-btn" title="Fullscreen (F)" aria-label="Fullscreen" onclick={Callback::from({
                            let on_fullscreen = on_fullscreen.clone();
                            move |_| on_fullscreen.emit(())
                        })}>{icons::fullscreen(22)}</button>
                    </div>
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_resolution_is_the_decoded_size() {
        // Direct play, or a transcode that keeps the size: one resolution.
        assert_eq!(
            video_resolution_label(Some((1920, 1080)), Some((1920, 1080))),
            "Video resolution: 1920x1080",
        );
        // A quality preset scaled the stream down: both, the played one first.
        assert_eq!(
            video_resolution_label(Some((854, 480)), Some((1920, 1080))),
            "Video resolution: 854x480 (source 1920x1080)",
        );
        // The item has no size for its video stream.
        assert_eq!(
            video_resolution_label(Some((1280, 720)), None),
            "Video resolution: 1280x720",
        );
        assert_eq!(
            video_resolution_label(Some((1280, 720)), Some((0, 0))),
            "Video resolution: 1280x720",
        );
    }

    #[test]
    fn video_resolution_names_the_source_only_when_scaled_down() {
        // Anamorphic video played directly: the element reports the display-aspect width.
        assert_eq!(
            video_resolution_label(Some((1024, 576)), Some((720, 576))),
            "Video resolution: 1024x576",
        );
        // Rotated phone video: the element reports the turned picture.
        assert_eq!(
            video_resolution_label(Some((1080, 1920)), Some((1920, 1080))),
            "Video resolution: 1080x1920",
        );
        // A transcode rounds an odd source size to an even one.
        assert_eq!(
            video_resolution_label(Some((854, 480)), Some((853, 480))),
            "Video resolution: 854x480",
        );
        assert_eq!(
            video_resolution_label(Some((1918, 1078)), Some((1920, 1080))),
            "Video resolution: 1918x1078",
        );
        // The first size past that rounding counts as scaled down.
        assert_eq!(
            video_resolution_label(Some((1916, 1077)), Some((1920, 1080))),
            "Video resolution: 1916x1077 (source 1920x1080)",
        );
        // An anamorphic source scaled down by a quality preset.
        assert_eq!(
            video_resolution_label(Some((854, 480)), Some((720, 576))),
            "Video resolution: 854x480 (source 720x576)",
        );
        // A rotated source scaled down.
        assert_eq!(
            video_resolution_label(Some((480, 854)), Some((1920, 1080))),
            "Video resolution: 480x854 (source 1920x1080)",
        );
    }

    #[test]
    fn video_resolution_is_a_placeholder_until_the_size_is_known() {
        // The line keeps its place while a new stream starts: no size yet, never a wrong one.
        assert_eq!(video_resolution_label(None, Some((1920, 1080))), "Video resolution: …");
        assert_eq!(video_resolution_label(None, None), "Video resolution: …");
        // An element without metadata reports 0x0.
        assert_eq!(
            video_resolution_label(Some((0, 0)), Some((1920, 1080))),
            "Video resolution: …",
        );
        assert_eq!(video_resolution_label(Some((1920, 0)), None), "Video resolution: …");
    }

    #[test]
    fn decoded_size_belongs_to_the_current_stream() {
        let reported = DecodedSize { video_key: "a:0".to_string(), width: 1920, height: 1080 };
        assert_eq!(decoded_size_for(Some(&reported), "a:0"), Some((1920, 1080)));
        // Another quality, audio track or seek restart: a new element, size not known yet.
        assert_eq!(decoded_size_for(Some(&reported), "b:0"), None);
        assert_eq!(decoded_size_for(Some(&reported), "a:1"), None);
        assert_eq!(decoded_size_for(None, "a:0"), None);
    }

    #[test]
    fn only_progressive_transcodes_use_short_tokens() {
        use api::TokenNeed;
        assert_eq!(stream_token_need(false, false, 7200.0, 0.0), TokenNeed::Short);
        let covering = TokenNeed::Covering { remaining_secs: 4500.0 };
        assert_eq!(stream_token_need(false, true, 7200.0, 2700.0), covering);
        assert_eq!(stream_token_need(true, false, 7200.0, 2700.0), covering);
        assert_eq!(stream_token_need(true, true, 7200.0, 2700.0), covering);
        let unknown = stream_token_need(false, true, 0.0, 0.0);
        let TokenNeed::Covering { remaining_secs } = unknown else { panic!() };
        assert!(remaining_secs.is_infinite());
    }

    #[test]
    fn native_hls_only_on_webkit_browsers() {
        const CHROME_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36";
        const EDGE_WIN: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36 Edg/158.0.0.0";
        const CHROME_ANDROID: &str = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Mobile Safari/537.36";
        const SAFARI_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15";
        const SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Mobile/15E148 Safari/604.1";
        const CHROME_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/158.0.0.0 Mobile/15E148 Safari/604.1";
        const FIREFOX_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:150.0) Gecko/20100101 Firefox/150.0";

        // Chromium-based browsers now answer "maybe" for HLS, but their built-in HLS
        // player fails on live (still-transcoding) playlists: keep them on fMP4.
        assert!(!native_hls_preferred("maybe", CHROME_MAC));
        assert!(!native_hls_preferred("maybe", EDGE_WIN));
        assert!(!native_hls_preferred("probably", CHROME_ANDROID));

        // WebKit browsers (including every iOS browser) keep native HLS.
        assert!(native_hls_preferred("maybe", SAFARI_MAC));
        assert!(native_hls_preferred("maybe", SAFARI_IPHONE));
        assert!(native_hls_preferred("maybe", CHROME_IPHONE));

        // No native HLS support at all.
        assert!(!native_hls_preferred("", FIREFOX_MAC));
        assert!(!native_hls_preferred("", CHROME_MAC));
    }

    fn mk_ep(id: &str, season: i32, ep: i32, name: &str) -> BaseItemDto {
        BaseItemDto {
            id: id.to_string(),
            name: name.to_string(),
            item_type: "Episode".to_string(),
            parent_index_number: Some(season),
            index_number: Some(ep),
            ..Default::default()
        }
    }

    #[test]
    fn cross_season_prev_and_next_episode_jumping() {
        let eps = vec![
            mk_ep("s0e1", 0, 1, "Special"),
            mk_ep("s2e1", 2, 1, "Season 2 Premiere"),
            mk_ep("s1e2", 1, 2, "Season 1 Finale"),
            mk_ep("s1e1", 1, 1, "Pilot"),
            mk_ep("s2e2", 2, 2, "Season 2 Finale"),
        ];

        // First episode of season 1: no previous (specials excluded), next is S1E2
        let (prev, next, first) = resolve_episode_neighbors(&eps, &eps[3]);
        assert!(prev.is_none());
        assert_eq!(next.as_ref().map(|e| e.id.as_str()), Some("s1e2"));
        assert_eq!(first.as_ref().map(|e| e.id.as_str()), Some("s1e1"));

        // Last episode of season 1: prev is S1E1, next jumps to S2E1!
        let (prev, next, _) = resolve_episode_neighbors(&eps, &eps[2]);
        assert_eq!(prev.as_ref().map(|e| e.id.as_str()), Some("s1e1"));
        assert_eq!(next.as_ref().map(|e| e.id.as_str()), Some("s2e1"));

        // First episode of season 2: prev jumps back to S1E2, next is S2E2!
        let (prev, next, _) = resolve_episode_neighbors(&eps, &eps[1]);
        assert_eq!(prev.as_ref().map(|e| e.id.as_str()), Some("s1e2"));
        assert_eq!(next.as_ref().map(|e| e.id.as_str()), Some("s2e2"));

        // Last episode of season 2: prev is S2E1, no next
        let (prev, next, _) = resolve_episode_neighbors(&eps, &eps[4]);
        assert_eq!(prev.as_ref().map(|e| e.id.as_str()), Some("s2e1"));
        assert!(next.is_none());

        // Watching a special directly (Season 0) includes Season 0
        let (prev, next, _) = resolve_episode_neighbors(&eps, &eps[0]);
        assert!(prev.is_none());
        assert_eq!(next.as_ref().map(|e| e.id.as_str()), Some("s1e1"));
    }

    #[test]
    fn player_settings_formatting_and_stream_url_builder() {
        assert_eq!(AspectRatio::Auto.css_object_fit(), "contain");
        assert_eq!(AspectRatio::Zoom.css_object_fit(), "cover");
        assert_eq!(AspectRatio::Stretch.css_object_fit(), "fill");
        assert_eq!(RepeatMode::RepeatAll.label(), "Repeat all");
        assert_eq!(QualityPreset::Auto.summary_label(), "Auto 8 Mbps");
        assert_eq!(QualityPreset::Mbps4.transcode_params(), Some((Some(720), 4_000_000)));

        assert_eq!(format_hms(65.0), "1:05");
        assert_eq!(format_hms(3661.0), "1:01:01");
        assert_eq!(format_offset(0.0), "0s");
        assert_eq!(format_offset(1.5), "+1.5s");
        assert_eq!(format_offset(-2.0), "-2.0s");
        assert_eq!(format_speed(1.0), "1x");
        assert_eq!(format_speed(1.25), "1.25x");
        assert_eq!(format_speed(4.0), "4.0x");

        let direct_url = build_stream_url("abc", "tok", true, QualityPreset::Auto, 0.0, None);
        assert_eq!(direct_url, "/Videos/abc/stream?static=true&stream_token=tok");

        let transcode_url =
            build_stream_url("abc", "tok", false, QualityPreset::Mbps4, 30.0, Some(2));
        assert!(transcode_url.contains("/Videos/abc/transcode.mp4?stream_token=tok"));
        assert!(transcode_url.contains("&startTimeTicks=300000000"));
        assert!(transcode_url.contains("&audioStreamIndex=2"));
        assert!(transcode_url.contains("&maxHeight=720"));
        assert!(transcode_url.contains("&videoBitrate=4000000"));
    }

    #[test]
    fn an_fmp4_stream_names_its_play_session() {
        let url = build_stream_url_for_platform(
            "vid1", "tok", false, QualityPreset::Mbps4, 0.0, None, false, false, "hls-vid1-1-0-0-4m",
        );
        assert!(url.starts_with("/Videos/vid1/transcode.mp4?stream_token=tok"), "{url}");
        assert!(url.contains("&playSessionId=hls-vid1-1-0-0-4m"), "{url}");
        let direct = build_stream_url_for_platform(
            "vid1", "tok", true, QualityPreset::Auto, 0.0, None, false, true, "hls-vid1-1-0-0-auto",
        );
        assert!(!direct.contains("playSessionId"), "{direct}");
        assert_eq!(
            stream_progress_url("vid1", "hls-vid1-1-0-0-4m"),
            "/Videos/vid1/StreamProgress?playSessionId=hls-vid1-1-0-0-4m"
        );
    }

    #[test]
    fn subtitle_and_cast_urls_carry_the_item_token() {
        assert_eq!(
            subtitle_url("vid1", 3, "st1.item", None),
            "/Videos/vid1/vid1/Subtitles/3/Stream.vtt?stream_token=st1.item"
        );
        assert_eq!(
            subtitle_url("vid1", 3, "st1.item", Some(50_000_000)),
            "/Videos/vid1/vid1/Subtitles/3/Stream.vtt?stream_token=st1.item&startTimeTicks=50000000"
        );
        assert_eq!(
            cast_stream_url("vid1", "st1.item", None, None),
            "/Videos/vid1/transcode.mp4?stream_token=st1.item"
        );
        assert_eq!(
            cast_stream_url("vid1", "st1.item", Some(2), Some((Some(720), 4_000_000))),
            "/Videos/vid1/transcode.mp4?stream_token=st1.item&audioStreamIndex=2&maxHeight=720\
             &videoBitrate=4000000"
        );
        assert_eq!(
            api::download_url("vid1", "st1.item"),
            "/Videos/vid1/stream?static=true&stream_token=st1.item"
        );
        assert_eq!(
            api::person_image_url("vid1", 4, Some("st1.images")),
            "/Items/vid1/Cast/4/Image?stream_token=st1.images&maxWidth=240&quality=90"
        );
    }

    /// Every media URL builder of the web client carries a stream token, never `api_key=`.
    #[test]
    fn no_session_token_in_media_urls() {
        let token = "st1.token";
        let item = BaseItemDto {
            id: "vid1".to_string(),
            image_tags: [("Primary".to_string(), "tag1".to_string())].into(),
            backdrop_image_tags: vec!["bd1".to_string()],
            ..Default::default()
        };
        let mut urls = Vec::new();
        for (is_direct, quality, use_hls) in [
            (true, QualityPreset::Auto, false),
            (true, QualityPreset::Auto, true),
            (false, QualityPreset::Auto, false),
            (false, QualityPreset::Mbps4, false),
            (false, QualityPreset::Auto, true),
            (false, QualityPreset::Kbps420, true),
        ] {
            urls.push(build_stream_url_for_platform(
                "vid1", token, is_direct, quality, 42.0, Some(1), use_hls, use_hls, "hls-vid1",
            ));
        }
        urls.push(subtitle_url("vid1", 2, token, None));
        urls.push(subtitle_url("vid1", 2, token, Some(10_000_000)));
        urls.push(cast_stream_url("vid1", token, None, None));
        urls.push(cast_stream_url("vid1", token, Some(1), Some((None, 40_000_000))));
        urls.push(api::download_url("vid1", token));
        urls.push(api::image_url_sized("vid1", "Primary", Some(token), None, None, None));
        urls.push(api::image_url_sized("vid1", "Primary", Some(token), Some("t"), Some(300), None));
        urls.push(api::item_image_url(&item, "Primary", Some(token)));
        urls.push(api::item_image_url(&item, "Backdrop", Some(token)));
        urls.push(api::item_image_url_sized(&item, "Primary", Some(token), None, Some(400)));
        urls.push(api::person_image_url("vid1", 0, Some(token)));
        urls.push(api::plugin_image_url("plugin1", Some(token)));
        urls.push(api::remote_image_src(Some(token), "https://images.example/a.jpg"));
        for url in &urls {
            assert!(!url.contains("api_key="), "{url}");
            assert!(url.contains(&format!("stream_token={token}")), "{url}");
        }
    }

    #[test]
    fn scrubber_displayed_time_prefers_active_drag_over_playback_ticks() {
        // During normal playback, displayed time tracks current_time
        assert_eq!(resolve_displayed_time(125.4, None), 125.4);
        // While dragging/scrubbing, displayed time stays locked to the user's scrub position
        assert_eq!(resolve_displayed_time(125.4, Some(600.0)), 600.0);
        // Negative values are clamped to 0.0
        assert_eq!(resolve_displayed_time(-5.0, None), 0.0);
        assert_eq!(resolve_displayed_time(12.0, Some(-1.0)), 0.0);

        // Seeking past 0.5s includes startTimeTicks; seeking to 0.0s omits it
        let url_zero = build_stream_url("abc", "tok", false, QualityPreset::Auto, 0.0, None);
        assert!(!url_zero.contains("startTimeTicks"));
        let url_one = build_stream_url("abc", "tok", false, QualityPreset::Auto, 1.0, None);
        assert!(url_one.contains("&startTimeTicks=10000000"));
    }

    #[test]
    fn playback_starts_where_it_was_taken_over() {
        assert_eq!(start_position(false, Some(3.0), 700.0), 3.0);
        assert_eq!(start_position(false, None, 700.0), 700.0);
        assert_eq!(start_position(false, None, 4.0), 0.0);
        assert_eq!(start_position(true, None, 700.0), 0.0);
    }

    #[test]
    fn a_subtitle_that_was_off_stays_off() {
        assert_eq!(start_subtitle(Some(-1), || Some(3)), None);
        assert_eq!(start_subtitle(Some(4), || Some(3)), Some(4));
        assert_eq!(start_subtitle(None, || Some(3)), Some(3));
    }

    /// What desktop Chrome answers to `canPlayType`, for the codecs it plays without hardware help.
    fn chrome_can_play(ty: &str) -> bool {
        let (mime, codecs) = ty.split_once("; codecs=\"").unwrap_or((ty, ""));
        matches!(mime, "video/mp4" | "video/webm" | "video/x-matroska")
            && codecs
                .trim_end_matches('"')
                .split(", ")
                .filter(|c| !c.is_empty())
                .all(|c| !(c.starts_with("hvc1") || c == "ac-3" || c == "ec-3"))
    }

    fn stream_of(stype: &str, codec: &str, is_default: bool) -> MediaStreamDto {
        MediaStreamDto {
            stream_type: stype.to_string(),
            codec: Some(codec.to_string()),
            is_default,
            ..Default::default()
        }
    }

    #[test]
    fn direct_play_follows_the_browsers_can_play_type() {
        let item = |c: &str| BaseItemDto { container: Some(c.to_string()), ..Default::default() };
        let h264_aac = vec![stream_of("Video", "h264", true), stream_of("Audio", "aac", true)];
        // MKV is played directly when the browser says so, and remuxed when it does not.
        assert!(!needs_remux_with(&item("mkv"), &h264_aac, false, &chrome_can_play));
        assert!(!needs_remux_with(&item("matroska,webm"), &h264_aac, false, &chrome_can_play));
        let asked = std::cell::RefCell::new(String::new());
        needs_remux_with(&item("mkv"), &h264_aac, false, &|t| {
            *asked.borrow_mut() = t.to_string();
            true
        });
        assert_eq!(*asked.borrow(), r#"video/x-matroska; codecs="avc1.640028, mp4a.40.2""#);
        assert!(needs_remux_with(&item("mkv"), &h264_aac, false, &|_| false));
        // Codecs the browser refuses, and containers it has no MIME type for.
        let hevc = vec![stream_of("Video", "hevc", true), stream_of("Audio", "aac", true)];
        assert!(needs_remux_with(&item("mkv"), &hevc, false, &chrome_can_play));
        let ac3 = vec![stream_of("Video", "h264", true), stream_of("Audio", "ac3", true)];
        assert!(needs_remux_with(&item("mkv"), &ac3, false, &chrome_can_play));
        assert!(needs_remux_with(&item("avi"), &h264_aac, false, &|_| true));
        let mpeg4 = vec![stream_of("Video", "mpeg4", true)];
        assert!(needs_remux_with(&item("mp4"), &mpeg4, false, &|_| true));
        // The default audio track decides, not the first.
        let two = vec![
            stream_of("Video", "h264", true),
            stream_of("Audio", "ac3", false),
            stream_of("Audio", "aac", true),
        ];
        assert!(!needs_remux_with(&item("mp4"), &two, false, &chrome_can_play));
        // Safari/iOS never ask: MKV stays remuxed there.
        assert!(needs_remux_with(&item("mkv"), &h264_aac, true, &|_| true));
    }

    #[test]
    fn webm_in_matroska_is_also_asked_as_webm() {
        let item = BaseItemDto { container: Some("matroska".to_string()), ..Default::default() };
        let vp9_opus = vec![stream_of("Video", "vp9", true), stream_of("Audio", "opus", true)];
        // A browser that knows WebM but not Matroska plays it directly.
        let webm_only = |t: &str| t.starts_with("video/webm");
        assert!(!needs_remux_with(&item, &vp9_opus, false, &webm_only));
        // The WebM question is not asked for what WebM cannot hold.
        let h264_aac = vec![stream_of("Video", "h264", true), stream_of("Audio", "aac", true)];
        assert!(needs_remux_with(&item, &h264_aac, false, &webm_only));
        let vp9_aac = vec![stream_of("Video", "vp9", true), stream_of("Audio", "aac", true)];
        assert!(needs_remux_with(&item, &vp9_aac, false, &webm_only));
        // Nor with another audio track WebM cannot hold, or a subtitle.
        let mut extra_ac3 = vp9_opus.clone();
        extra_ac3.push(stream_of("Audio", "ac3", false));
        assert!(needs_remux_with(&item, &extra_ac3, false, &webm_only));
        let mut subbed = vp9_opus.clone();
        subbed.push(stream_of("Subtitle", "subrip", false));
        assert!(needs_remux_with(&item, &subbed, false, &webm_only));
        // A sidecar subtitle is no stream of the file.
        let mut sidecar = vp9_opus.clone();
        sidecar.push(MediaStreamDto { is_external: true, ..stream_of("Subtitle", "srt", false) });
        assert!(!needs_remux_with(&item, &sidecar, false, &webm_only));
    }

    #[test]
    fn direct_play_falls_back_to_a_transcode_once() {
        // Decode (3) and unsupported (4) errors of a direct play; not network (2) or aborts (1).
        assert!(direct_play_fallback(true, 3, false));
        assert!(direct_play_fallback(true, 4, false));
        assert!(!direct_play_fallback(true, 2, false));
        assert!(!direct_play_fallback(true, 1, false));
        // Only once, and only for direct play.
        assert!(!direct_play_fallback(true, 3, true));
        assert!(!direct_play_fallback(false, 3, false));
    }

    #[test]
    fn direct_play_tokens_cover_the_whole_file() {
        use api::TokenNeed;
        let covering = TokenNeed::Covering { remaining_secs: 7200.0 };
        // A seek back to the start must not outlive the token, wherever playback resumed.
        assert_eq!(stream_token_need(true, false, 7200.0, 0.0), covering);
        assert_eq!(token_start(true, 2700.0), 0.0);
        assert_eq!(token_start(false, 2700.0), 2700.0);
    }

    #[test]
    fn can_play_answers_are_asked_once() {
        let asked = std::cell::Cell::new(0);
        let cache = std::cell::RefCell::new(std::collections::HashMap::new());
        let ask = |_: &str| {
            asked.set(asked.get() + 1);
            true
        };
        assert!(memoized_can_play(&cache, "video/mp4", &ask));
        assert!(memoized_can_play(&cache, "video/mp4", &ask));
        assert!(memoized_can_play(&cache, "video/webm", &ask));
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn safari_and_ios_direct_play_and_hls_url_selection() {
        let mk_stream = |stype: &str, codec: &str, is_default: bool| MediaStreamDto {
            stream_type: stype.to_string(),
            codec: Some(codec.to_string()),
            is_default,
            ..Default::default()
        };
        let chrome = chrome_can_play;
        let mut item = BaseItemDto {
            id: "vid1".to_string(),
            container: Some("mp4".to_string()),
            ..Default::default()
        };

        // MP4 H.264 + AAC direct-plays on Safari/iOS and Chrome
        let h264_aac = vec![mk_stream("Video", "h264", true), mk_stream("Audio", "aac", true)];
        assert!(!needs_remux_with(&item, &h264_aac, true, &chrome));
        assert!(!needs_remux_with(&item, &h264_aac, false, &chrome));

        // Silent MP4 H.264 (0 audio tracks) direct-plays on Safari/iOS
        let silent = vec![mk_stream("Video", "h264", true)];
        assert!(!needs_remux_with(&item, &silent, true, &chrome));

        // MP4 with HEVC or Opus audio forces HLS remux/transcode on Safari/iOS
        let hevc_aac = vec![mk_stream("Video", "hevc", true), mk_stream("Audio", "aac", true)];
        assert!(needs_remux_with(&item, &hevc_aac, true, &chrome));
        let h264_opus = vec![mk_stream("Video", "h264", true), mk_stream("Audio", "opus", true)];
        assert!(needs_remux_with(&item, &h264_opus, true, &chrome));

        // WebM direct-plays on Chrome/Firefox but remuxes to HLS on Safari/iOS
        item.container = Some("webm".to_string());
        let vp9_opus = vec![mk_stream("Video", "vp9", true), mk_stream("Audio", "opus", true)];
        assert!(needs_remux_with(&item, &vp9_opus, true, &chrome));
        assert!(!needs_remux_with(&item, &vp9_opus, false, &chrome));

        // HLS URL builder emits master.m3u8 with stream_token, playSessionId, and seek and
        // quality params
        let hls_url = |whole_item| {
            build_stream_url_for_platform(
                "vid1",
                "tok123",
                false,
                QualityPreset::Mbps4,
                12.0,
                Some(1),
                true,
                whole_item,
                "hls-vid1-123-0-1-4m",
            )
        };
        assert_eq!(
            hls_url(false),
            "/Videos/vid1/master.m3u8?stream_token=tok123&playSessionId=hls-vid1-123-0-1-4m\
             &startTimeTicks=120000000&audioStreamIndex=1&maxHeight=720&videoBitrate=4000000"
        );
        assert_eq!(
            hls_url(true),
            "/Videos/vid1/master.m3u8?stream_token=tok123&playSessionId=hls-vid1-123-0-1-4m\
             &startTimeTicks=120000000&wholeItem=true&audioStreamIndex=1&maxHeight=720&videoBitrate=4000000"
        );
    }

    #[test]
    fn apples_player_gets_a_stream_of_the_whole_item() {
        let runtime = Some(13_200_000_000);
        // Its full screen shows the length and the times of the stream: they must be the item's.
        assert!(plays_whole_item(false, true, runtime));
        assert_eq!(element_time_offset(plays_whole_item(false, true, runtime), 600.0), 0.0);
        // The server can list the segments only of an item whose length it knows.
        assert!(!plays_whole_item(false, true, None));
        assert!(!plays_whole_item(false, true, Some(0)));
        // The progressive stream of other browsers starts where it is asked to.
        assert!(!plays_whole_item(false, false, runtime));
        assert!(plays_whole_item(true, false, None) && plays_whole_item(true, true, None));
    }

    #[test]
    fn a_refused_start_shows_tap_to_play_even_before_any_data_loads() {
        // iOS can refuse play() before it loads anything: the element stays paused with no
        // data, so the player is still "loading". Only a tap can start it.
        assert_eq!(center_overlay(false, true, true, true), CenterOverlay::TapToPlay);
        assert_eq!(center_overlay(false, true, true, false), CenterOverlay::TapToPlay);
    }

    #[test]
    fn the_centre_shows_errors_first_then_the_spinner_while_loading() {
        assert_eq!(center_overlay(true, true, true, true), CenterOverlay::Error);
        assert_eq!(center_overlay(false, false, false, true), CenterOverlay::Spinner);
        // Paused by the user, still buffering: no Tap to Play.
        assert_eq!(center_overlay(false, false, true, true), CenterOverlay::Spinner);
        assert_eq!(center_overlay(false, false, false, false), CenterOverlay::Nothing);
        assert_eq!(center_overlay(false, false, true, false), CenterOverlay::Nothing);
    }

    #[test]
    fn safari_stalled_event_does_not_stick_loading_spinner_while_playing() {
        // Safari HLS fires `stalled` when buffer is full (readyState 3 or 4) — must NOT show spinner
        assert!(!should_show_buffering_on_stall(4, false));
        assert!(!should_show_buffering_on_stall(3, false));
        // Paused video must not show stall spinner
        assert!(!should_show_buffering_on_stall(2, true));
        // Genuine underrun while playing (readyState < 3) DOES show spinner
        assert!(should_show_buffering_on_stall(2, false));
        assert!(should_show_buffering_on_stall(1, false));

        // Advancing timeupdate always clears stuck spinner even if Safari skipped `playing`
        assert!(should_clear_buffering_on_timeupdate(2, false, 1.25, 1.0));
        assert!(should_clear_buffering_on_timeupdate(4, false, 0.0, 0.0));
        assert!(!should_clear_buffering_on_timeupdate(1, true, 0.0, 0.0));
    }

    #[test]
    fn a_refused_transcode_names_the_limit_instead_of_an_unsupported_format() {
        // The stream was asked for 10.5 s ago and refused after its 10 s wait for a slot.
        assert!(refusal_explains_failure(0.4, 10_500.0));
        // Up to 2 s more for the network and clocks.
        assert!(refusal_explains_failure(12.0, 10_500.0));
        // A refusal from before this stream was asked for was another stream's.
        assert!(!refusal_explains_failure(13.0, 10_500.0));
        assert!(!refusal_explains_failure(f64::NAN, 10_500.0));
        assert!(!refusal_explains_failure(-1.0, 10_500.0));

        let msg = transcode_limit_message("max_transcodes_per_user", 3);
        assert_eq!(
            msg,
            "You are already playing 3 videos that need transcoding, the most one account may \
             play at once. Stop one of them, or ask the server admin to raise \
             max_transcodes_per_user."
        );
        let msg = transcode_limit_message("max_remuxes_per_user", 1);
        assert!(msg.starts_with("You are already playing 1 video that needs remuxing"), "{msg}");
        assert!(msg.ends_with("raise max_remuxes_per_user."), "{msg}");
        for (limit, n) in [("max_transcodes", 4), ("max_remuxes", 16)] {
            let msg = transcode_limit_message(limit, n);
            assert!(msg.starts_with("The server is already "), "{msg}");
            assert!(msg.contains(&format!(" {n} videos")), "{msg}");
            assert!(msg.ends_with(&format!("raise {limit}.")), "{msg}");
        }
        let msg = transcode_limit_message("max_something_new", 2);
        assert!(msg.contains("max_something_new") && msg.contains('2'), "{msg}");
        assert!(!msg.contains("not supported"));
    }

    #[test]
    fn failed_transcode_restarts_at_most_once_per_ten_seconds() {
        // Network and decode errors of transcoded streams restart; other errors show the error.
        assert!(is_restartable_stream_error(2, false));
        assert!(is_restartable_stream_error(3, false));
        assert!(!is_restartable_stream_error(1, false));
        assert!(!is_restartable_stream_error(4, false));

        // Playing: restart at once.
        let mut restarts = AutoRestart::default();
        assert_eq!(restarts.on_error(true, false, 1_000.0), ErrorAction::Restart);
        // The restarted stream failed before it played: show the error.
        assert_eq!(restarts.on_error(true, false, 60_000.0), ErrorAction::ShowError);

        restarts.played();
        // It played, but failed again within 10 s of the last restart.
        assert_eq!(restarts.on_error(true, false, 5_000.0), ErrorAction::ShowError);
        assert_eq!(restarts.on_error(true, false, 11_000.0), ErrorAction::Restart);
        restarts.played();
        // Errors a restart would not fix.
        assert_eq!(restarts.on_error(false, false, 60_000.0), ErrorAction::ShowError);
    }

    #[test]
    fn direct_play_network_error_restarts() {
        // A direct-play URL whose item token expired (a long pause, a replay late in the
        // token's life) fails its next Range request with a network error: restart it at the
        // current position with a new URL, which gets a fresh token.
        assert!(is_restartable_stream_error(2, true));
        // A decode error or an unsupported source would fail the same way again.
        assert!(!is_restartable_stream_error(3, true));
        assert!(!is_restartable_stream_error(4, true));
        assert!(!is_restartable_stream_error(1, true));
    }

    #[test]
    fn failed_transcode_waits_for_play_while_paused() {
        // Paused (e.g. the session was reaped while the phone slept): no restart, no error
        // card, and the next Play restarts once.
        let mut restarts = AutoRestart::default();
        assert_eq!(restarts.on_error(true, true, 1_000.0), ErrorAction::RestartOnPlay);
        assert_eq!(restarts.on_error(true, true, 2_000.0), ErrorAction::RestartOnPlay);
        assert!(restarts.on_play(300_000.0));
        assert!(!restarts.on_play(300_500.0));
        // That restart failed before it played: show the error, paused or not.
        assert_eq!(restarts.on_error(true, true, 301_000.0), ErrorAction::ShowError);

        // The rate limit still applies to errors while paused.
        restarts.played();
        assert_eq!(restarts.on_error(true, true, 305_000.0), ErrorAction::ShowError);
        assert!(!restarts.on_play(305_500.0));
        assert_eq!(restarts.on_error(true, true, 311_000.0), ErrorAction::RestartOnPlay);

        // Playing again, e.g. after a seek, drops a pending restart; so does an error card.
        restarts.played();
        assert!(!restarts.on_play(312_000.0));
        assert_eq!(restarts.on_error(true, true, 320_000.0), ErrorAction::RestartOnPlay);
        assert_eq!(restarts.on_error(false, true, 320_500.0), ErrorAction::ShowError);
        assert!(!restarts.on_play(321_000.0));

        // Without a failure, Play is an ordinary play.
        assert!(!AutoRestart::default().on_play(1_000.0));
    }
}
