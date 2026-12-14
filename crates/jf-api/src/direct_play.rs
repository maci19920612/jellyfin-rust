//! Whether a client can direct play a media source, from the `DeviceProfile` and the options of
//! its `PlaybackInfo` request (upstream Jellyfin's `PlaybackInfoDto`).
//!
//! Field names are matched case-insensitively, since upstream accepts both `DeviceProfile` and
//! `deviceProfile`.

use jf_model::MediaStreamInfo;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DirectPlayProfile {
    #[serde(default, rename = "container")]
    pub container: Option<String>,
    #[serde(default, rename = "audiocodec")]
    pub audio_codec: Option<String>,
    #[serde(default, rename = "videocodec")]
    pub video_codec: Option<String>,
    #[serde(default, rename = "type")]
    pub profile_type: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceProfile {
    #[serde(default, rename = "directplayprofiles")]
    pub direct_play_profiles: Vec<DirectPlayProfile>,
    #[serde(default, rename = "maxstreamingbitrate")]
    pub max_streaming_bitrate: Option<i64>,
}

/// What a client asked for, from the body and the query of a `PlaybackInfo` request.
#[derive(Debug, Clone, Default)]
pub struct PlaybackRequest {
    pub device_profile: Option<DeviceProfile>,
    pub enable_direct_play: Option<bool>,
    pub enable_direct_stream: Option<bool>,
    pub max_streaming_bitrate: Option<i64>,
    pub audio_stream_index: Option<i32>,
    pub start_time_ticks: Option<i64>,
}

/// Lower-cases every object key, recursively.
fn lower_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k.to_ascii_lowercase(), lower_keys(v))).collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(lower_keys).collect()),
        other => other,
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl PlaybackRequest {
    /// Reads the JSON `body` (anything unreadable counts as empty) and the `query` pairs, which
    /// win over the body as they do upstream.
    pub fn parse(body: &[u8], query: &[(String, String)]) -> Self {
        let mut req = PlaybackRequest::default();
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body).map(lower_keys) {
            req.device_profile = map.get("deviceprofile").cloned().and_then(|v| serde_json::from_value(v).ok());
            req.enable_direct_play = map.get("enabledirectplay").and_then(Value::as_bool);
            req.enable_direct_stream = map.get("enabledirectstream").and_then(Value::as_bool);
            req.max_streaming_bitrate = map.get("maxstreamingbitrate").and_then(Value::as_i64);
            req.audio_stream_index = map.get("audiostreamindex").and_then(Value::as_i64).map(|i| i as i32);
            req.start_time_ticks = map.get("starttimeticks").and_then(Value::as_i64);
        }
        for (k, v) in query {
            match k.to_ascii_lowercase().as_str() {
                "enabledirectplay" => req.enable_direct_play = parse_bool(v).or(req.enable_direct_play),
                "enabledirectstream" => req.enable_direct_stream = parse_bool(v).or(req.enable_direct_stream),
                "maxstreamingbitrate" => req.max_streaming_bitrate = v.parse().ok().or(req.max_streaming_bitrate),
                "audiostreamindex" => req.audio_stream_index = v.parse().ok().or(req.audio_stream_index),
                "starttimeticks" => req.start_time_ticks = v.parse().ok().or(req.start_time_ticks),
                _ => {}
            }
        }
        req
    }
}

/// What the client may do with a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Playability {
    pub direct_play: bool,
    pub direct_stream: bool,
}

fn container_names(c: &str) -> Vec<String> {
    c.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .map(|s| match s.as_str() {
            "matroska" => "mkv".to_string(),
            "m4v" | "mov" | "m4a" => "mp4".to_string(),
            _ => s,
        })
        .collect()
}

fn codec_name(c: &str) -> String {
    match c.trim().to_ascii_lowercase().as_str() {
        "h265" => "hevc".to_string(),
        "avc" => "h264".to_string(),
        other => other.to_string(),
    }
}

/// Whether `value` is in the comma list `list`; an empty list allows everything and a leading
/// `-` turns it into a list of exclusions.
fn list_allows(list: Option<&str>, values: &[String]) -> bool {
    let Some(list) = list.map(str::trim).filter(|l| !l.is_empty()) else { return true };
    let (negated, list) = match list.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, list),
    };
    let items: Vec<String> = list.split(',').map(codec_name).collect();
    let found = values.iter().any(|v| items.contains(v));
    found != negated
}

/// The bitrate of a source in bit/s: the sum of its streams' when all give one, else its size
/// over its duration.
pub fn source_bitrate(streams: &[MediaStreamInfo], size_bytes: Option<i64>, runtime_ticks: Option<i64>) -> Option<i64> {
    let media: Vec<_> = streams.iter().filter(|s| s.stream_type == "Video" || s.stream_type == "Audio").collect();
    if !media.is_empty() && media.iter().all(|s| s.bit_rate.is_some()) {
        return Some(media.iter().filter_map(|s| s.bit_rate).sum());
    }
    let secs = runtime_ticks? as f64 / 10_000_000.0;
    let size = size_bytes?;
    (secs > 0.0).then(|| (size as f64 * 8.0 / secs) as i64)
}

pub struct Source<'a> {
    pub container: Option<&'a str>,
    pub is_audio: bool,
    pub streams: &'a [MediaStreamInfo],
    pub bitrate: Option<i64>,
}

impl Source<'_> {
    /// The audio stream played: the requested one, else the default, else the first.
    fn audio(&self, index: Option<i32>) -> Option<&MediaStreamInfo> {
        let audio = || self.streams.iter().filter(|s| s.stream_type == "Audio");
        index
            .and_then(|i| audio().find(|s| s.index == i))
            .or_else(|| audio().find(|s| s.is_default))
            .or_else(|| audio().next())
    }
}

/// What `req` allows for `source`. Without a device profile (or any of the limits) a source can
/// be direct played.
pub fn evaluate(source: &Source, req: &PlaybackRequest) -> Playability {
    let mut direct_play = req.enable_direct_play != Some(false);
    let mut direct_stream = req.enable_direct_stream != Some(false);

    let limit = req
        .max_streaming_bitrate
        .or(req.device_profile.as_ref().and_then(|p| p.max_streaming_bitrate))
        .filter(|l| *l > 0);
    if let (Some(limit), Some(bitrate)) = (limit, source.bitrate) {
        if bitrate > limit {
            direct_play = false;
        }
    }

    if let Some(profile) = &req.device_profile {
        let containers = source.container.map(container_names).unwrap_or_default();
        let video: Vec<String> = source
            .streams
            .iter()
            .find(|s| s.stream_type == "Video")
            .and_then(|s| s.codec.as_deref())
            .map(|c| vec![codec_name(c)])
            .unwrap_or_default();
        let audio: Vec<String> = source
            .audio(req.audio_stream_index)
            .and_then(|s| s.codec.as_deref())
            .map(|c| vec![codec_name(c)])
            .unwrap_or_default();
        let wanted_type = if source.is_audio { "audio" } else { "video" };
        let matches = profile.direct_play_profiles.iter().any(|p| {
            p.profile_type.as_deref().map_or(true, |t| t.eq_ignore_ascii_case(wanted_type))
                && match p.container.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                    None => true,
                    Some(c) => {
                        let (neg, c) = c.strip_prefix('-').map_or((false, c), |r| (true, r));
                        let listed = container_names(c);
                        containers.iter().any(|n| listed.contains(n)) != neg
                    }
                }
                && (source.is_audio || video.is_empty() || list_allows(p.video_codec.as_deref(), &video))
                && (audio.is_empty() || list_allows(p.audio_codec.as_deref(), &audio))
        });
        if !matches {
            direct_play = false;
            // A direct stream sends the file as it is, so it needs the same match.
            direct_stream = false;
        }
    }
    Playability { direct_play, direct_stream }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(codec: &str, kind: &str, index: i32, default: bool) -> MediaStreamInfo {
        MediaStreamInfo {
            codec: Some(codec.into()), stream_type: kind.into(), index, language: None, title: None,
            display_title: None, width: None, height: None, bit_rate: None, channels: None,
            sample_rate: None, is_default: default, is_forced: false, is_external: false,
        }
    }

    fn req(body: &str) -> PlaybackRequest {
        PlaybackRequest::parse(body.as_bytes(), &[])
    }

    fn eval(container: &str, streams: &[MediaStreamInfo], r: &PlaybackRequest) -> Playability {
        evaluate(&Source { container: Some(container), is_audio: false, streams, bitrate: Some(800_000) }, r)
    }

    #[test]
    fn container_aliases_and_lists() {
        let s = [st("h264", "Video", 0, true), st("aac", "Audio", 1, true)];
        let r = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"matroska,webm"}]}}"#);
        assert!(eval("mkv", &s, &r).direct_play);
        assert!(eval("matroska,webm", &s, &r).direct_play);
        assert!(!eval("mp4", &s, &r).direct_play);
        let r = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"mp4"}]}}"#);
        assert!(eval("mov", &s, &r).direct_play);
        assert!(eval("m4v", &s, &r).direct_play);
    }

    #[test]
    fn codecs_empty_means_any_and_dash_excludes() {
        let s = [st("hevc", "Video", 0, true), st("ac3", "Audio", 1, true)];
        let any = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"mkv","VideoCodec":"","AudioCodec":null}]}}"#);
        assert!(eval("mkv", &s, &any).direct_play);
        let h265 = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"mkv","VideoCodec":"h265"}]}}"#);
        assert!(eval("mkv", &s, &h265).direct_play);
        let not_ac3 = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"mkv","AudioCodec":"-ac3"}]}}"#);
        assert!(!eval("mkv", &s, &not_ac3).direct_play);
    }

    #[test]
    fn silent_video_ignores_audio_codec() {
        let s = [st("h264", "Video", 0, true)];
        let r = req(r#"{"DeviceProfile":{"DirectPlayProfiles":[{"Container":"mp4","AudioCodec":"aac"}]}}"#);
        assert!(eval("mp4", &s, &r).direct_play);
    }

    #[test]
    fn query_wins_over_body_and_limits_apply_without_profile() {
        let s = [st("h264", "Video", 0, true)];
        let r = PlaybackRequest::parse(
            br#"{"EnableDirectPlay":true,"MaxStreamingBitrate":900000}"#,
            &[("enableDirectPlay".into(), "false".into())],
        );
        assert_eq!(eval("mp4", &s, &r), Playability { direct_play: false, direct_stream: true });
        let r = req(r#"{"MaxStreamingBitrate":500000}"#);
        assert!(!eval("mp4", &s, &r).direct_play);
        assert!(eval("mp4", &s, &PlaybackRequest::default()).direct_play);
        assert!(req("not json").device_profile.is_none());
    }

    #[test]
    fn bitrate_from_streams_or_size() {
        assert_eq!(source_bitrate(&[], Some(10_000_000), Some(100 * 10_000_000)), Some(800_000));
        let mut v = st("h264", "Video", 0, true);
        v.bit_rate = Some(1000);
        let mut a = st("aac", "Audio", 1, true);
        a.bit_rate = Some(200);
        assert_eq!(source_bitrate(&[v, a], None, None), Some(1200));
        assert_eq!(source_bitrate(&[], None, None), None);
    }
}
