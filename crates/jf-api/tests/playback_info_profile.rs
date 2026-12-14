//! `PlaybackInfo` and the client's `DeviceProfile`: direct play only when the client says it can.

mod common;

use common::TestHarness;
use http::{Method, StatusCode};
use jf_db::ItemRow;
use serde_json::{json, Value};

const TICKS: i64 = 10_000_000;
const MKV: &str = "a1000000000000000000000000000001";
const MP4: &str = "a2000000000000000000000000000002";

fn stream(codec: &str, kind: &str, index: i32, default: bool) -> Value {
    json!({
        "Codec": codec, "Type": kind, "Index": index, "Language": null, "Title": null,
        "DisplayTitle": null, "Width": null, "Height": null, "BitRate": null, "Channels": null,
        "SampleRate": null, "IsDefault": default, "IsForced": false, "IsExternal": false
    })
}

/// A 100 s, 10 MB movie (800 kbit/s) of `container` with H.264 video and `audio` tracks.
async fn movie(h: &TestHarness, id: &str, container: &str, video: &str, audio: &[&str]) {
    media(h, id, "Movie", container, Some(video), audio).await
}

async fn media(h: &TestHarness, id: &str, item_type: &str, container: &str, video: Option<&str>, audio: &[&str]) {
    let mut streams: Vec<Value> = video.map(|v| stream(v, "Video", 0, true)).into_iter().collect();
    for (i, a) in audio.iter().enumerate() {
        streams.push(stream(a, "Audio", 1 + i as i32, i == 0));
    }
    put(h, id, item_type, container, streams).await
}

async fn put(h: &TestHarness, id: &str, item_type: &str, container: &str, streams: Vec<Value>) {
    let lib = match h.state.db.get_library_by_name("Movies").await.unwrap() {
        Some(lib) => lib,
        None => h.state.db.create_library("Movies", "movies", &[]).await.unwrap(),
    };
    let item = ItemRow {
        id: id.into(),
        library_id: lib.id,
        item_type: item_type.into(),
        name: format!("Movie {id}"),
        sort_name: format!("movie {id}"),
        path: Some(format!("/nowhere/{id}.{}", if container == "matroska" { "mkv" } else { "mp4" })),
        container: Some(container.into()),
        runtime_ticks: Some(100 * TICKS),
        size_bytes: Some(10_000_000),
        media_streams_json: serde_json::to_string(&streams).unwrap(),
        ..Default::default()
    };
    h.state.db.upsert_item(&item).await.unwrap();
}

async fn info(h: &TestHarness, token: &str, id: &str, query: &str, body: Option<Value>) -> Value {
    let method = if body.is_some() { Method::POST } else { Method::GET };
    let (st, v) = h.json_req(method, &format!("/Items/{id}/PlaybackInfo{query}"), Some(token), body).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["MediaSources"][0].clone()
}

fn chrome() -> Value {
    json!({ "DeviceProfile": { "DirectPlayProfiles": [
        { "Container": "mp4,m4v,webm", "Type": "Video", "VideoCodec": "h264,vp9", "AudioCodec": "aac,mp3,opus" },
        { "Container": "mkv", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac" }
    ] } })
}

#[tokio::test]
async fn no_profile_direct_plays() {
    let h = TestHarness::new("pbi_noprofile").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MKV, "matroska", "hevc", &["ac3"]).await;
    for body in [None, Some(json!({}))] {
        let s = info(&h, &token, MKV, "", body).await;
        assert_eq!(s["SupportsDirectPlay"], true);
        assert_eq!(s["SupportsDirectStream"], true);
        assert!(s["TranscodingUrl"].as_str().is_some());
    }
}

#[tokio::test]
async fn matching_profile_direct_plays() {
    let h = TestHarness::new("pbi_match").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MKV, "matroska", "h264", &["aac"]).await;
    movie(&h, MP4, "mov", "h264", &["aac"]).await;
    for id in [MKV, MP4] {
        let s = info(&h, &token, id, "", Some(chrome())).await;
        assert_eq!(s["SupportsDirectPlay"], true, "{id}");
        assert_eq!(s["SupportsDirectStream"], true, "{id}");
    }
    // Lower-case field names are accepted too.
    let s = info(&h, &token, MKV, "", Some(json!({ "deviceProfile": { "directPlayProfiles": [{ "container": "matroska" }] } }))).await;
    assert_eq!(s["SupportsDirectPlay"], true);
}

#[tokio::test]
async fn non_matching_profile_transcodes() {
    let h = TestHarness::new("pbi_nomatch").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MKV, "matroska", "hevc", &["aac"]).await; // video codec
    movie(&h, MP4, "mov", "h264", &["ac3"]).await; // audio codec
    let s = info(&h, &token, MKV, "", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], false);
    assert_eq!(s["SupportsTranscoding"], true);
    let url = s["TranscodingUrl"].as_str().unwrap();
    assert!(url.starts_with(&format!("/Videos/{MKV}/master.m3u8?")), "{url}");
    assert!(url.contains(&format!("MediaSourceId={MKV}")), "{url}");
    assert!(url.contains("PlaySessionId="), "{url}");
    let s = info(&h, &token, MP4, "", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    // Container.
    let only_webm = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "webm", "Type": "Video" }] } });
    let s = info(&h, &token, MP4, "", Some(only_webm)).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    // Another type's profile does not count.
    let audio_only = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "mp4", "Type": "Audio" }] } });
    assert_eq!(info(&h, &token, MP4, "", Some(audio_only)).await["SupportsDirectPlay"], false);
}

#[tokio::test]
async fn chosen_audio_track_decides() {
    let h = TestHarness::new("pbi_audio").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac", "ac3"]).await;
    assert_eq!(info(&h, &token, MP4, "", Some(chrome())).await["SupportsDirectPlay"], true);
    let s = info(&h, &token, MP4, "?AudioStreamIndex=2", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert!(s["TranscodingUrl"].as_str().unwrap().contains("AudioStreamIndex=2"));
}

#[tokio::test]
async fn enable_direct_play_false() {
    let h = TestHarness::new("pbi_disabled").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac"]).await;
    let s = info(&h, &token, MP4, "?EnableDirectPlay=false", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], true);
    let s = info(&h, &token, MP4, "", Some(json!({ "EnableDirectPlay": false, "EnableDirectStream": false }))).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], false);
}

#[tokio::test]
async fn bitrate_limit() {
    let h = TestHarness::new("pbi_bitrate").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac"]).await; // 800 kbit/s
    assert_eq!(info(&h, &token, MP4, "?MaxStreamingBitrate=900000", Some(chrome())).await["SupportsDirectPlay"], true);
    assert_eq!(info(&h, &token, MP4, "?MaxStreamingBitrate=500000", Some(chrome())).await["SupportsDirectPlay"], false);
    let s = info(&h, &token, MP4, "", Some(json!({ "MaxStreamingBitrate": 500000 }))).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    let mut profile = chrome();
    profile["DeviceProfile"]["MaxStreamingBitrate"] = json!(500000);
    assert_eq!(info(&h, &token, MP4, "", Some(profile)).await["SupportsDirectPlay"], false);
}

#[tokio::test]
async fn stored_container_names_match() {
    let h = TestHarness::new("pbi_stored").await;
    let (token, _) = h.complete_setup_and_login().await;
    // The probe stores FFmpeg's demuxer names: WebM files as "matroska", TS as "mpegts".
    movie(&h, MKV, "matroska", "vp9", &["opus"]).await;
    movie(&h, MP4, "mpegts", "h264", &["aac"]).await;
    let webm = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "webm", "Type": "Video", "VideoCodec": "vp8,vp9", "AudioCodec": "opus,vorbis" }] } });
    assert_eq!(info(&h, &token, MKV, "", Some(webm.clone())).await["SupportsDirectPlay"], true);
    let ts = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "ts", "Type": "Video" }] } });
    assert_eq!(info(&h, &token, MP4, "", Some(ts)).await["SupportsDirectPlay"], true);
    // An h264/aac Matroska file is not WebM.
    movie(&h, "a3000000000000000000000000000003", "matroska", "h264", &["aac"]).await;
    assert_eq!(info(&h, &token, "a3000000000000000000000000000003", "", Some(webm)).await["SupportsDirectPlay"], false);
}

#[tokio::test]
async fn transcoding_url_needs_no_header() {
    let h = TestHarness::new("pbi_url").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MKV, "matroska", "hevc", &["aac"]).await;
    let s = info(&h, &token, MKV, "?StartTimeTicks=600000000&AudioStreamIndex=-1", Some(chrome())).await;
    let url = s["TranscodingUrl"].as_str().unwrap();
    assert!(url.contains("stream_token="), "{url}");
    assert!(!url.contains("StartTimeTicks"), "{url}");
    assert!(!url.contains("AudioStreamIndex"), "{url}");
    assert!(!url.contains(&token), "session token in {url}");
    let (st, _) = h.json_req(Method::GET, url, None, None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn bitrate_limit_transcodes_the_video() {
    let h = TestHarness::new("pbi_bitrate_url").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac"]).await; // 800 kbit/s
    let s = info(&h, &token, MP4, "?MaxStreamingBitrate=500000", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], false);
    let url = s["TranscodingUrl"].as_str().unwrap();
    assert!(url.contains("VideoBitrate=308000"), "{url}"); // 500000 less 192000 of audio
    let s = info(&h, &token, MP4, "?MaxStreamingBitrate=900000", Some(chrome())).await;
    assert_eq!(s["SupportsDirectStream"], true);
    assert!(!s["TranscodingUrl"].as_str().unwrap().contains("VideoBitrate"));
}

#[tokio::test]
async fn audio_items_stay_playable() {
    let h = TestHarness::new("pbi_audio_item").await;
    let (token, _) = h.complete_setup_and_login().await;
    media(&h, MP4, "Audio", "mp3", None, &["mp3"]).await;
    let video_only = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "mp4", "Type": "Video" }] } });
    let s = info(&h, &token, MP4, "", Some(video_only)).await;
    assert_eq!(s["SupportsTranscoding"], false);
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], true);
}

#[tokio::test]
async fn secondary_audio_condition() {
    let h = TestHarness::new("pbi_secondary").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac", "aac"]).await;
    let mut profile = chrome();
    profile["DeviceProfile"]["CodecProfiles"] = json!([
        { "Type": "VideoAudio", "Conditions": [{ "Condition": "Equals", "Property": "IsSecondaryAudio", "Value": "false", "IsRequired": false }] }
    ]);
    assert_eq!(info(&h, &token, MP4, "?AudioStreamIndex=1", Some(profile.clone())).await["SupportsDirectPlay"], true);
    let s = info(&h, &token, MP4, "?AudioStreamIndex=2", Some(profile)).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    // The static file would play the default track, so it is no direct stream either.
    assert_eq!(s["SupportsDirectStream"], false);
    // Without the condition a second AAC track direct plays, as before.
    assert_eq!(info(&h, &token, MP4, "?AudioStreamIndex=2", Some(chrome())).await["SupportsDirectPlay"], true);
}

#[tokio::test]
async fn video_bitrate_leaves_room_for_the_output_audio() {
    let h = TestHarness::new("pbi_audio_room").await;
    let (token, _) = h.complete_setup_and_login().await;
    // The transcode re-encodes the audio at 192 kbit/s whatever the source's was.
    let mut audio = stream("flac", "Audio", 1, true);
    audio["BitRate"] = json!(1_000_000);
    put(&h, MP4, "Movie", "mov", vec![stream("h264", "Video", 0, true), audio]).await;
    let s = info(&h, &token, MP4, "?MaxStreamingBitrate=500000", Some(chrome())).await;
    let url = s["TranscodingUrl"].as_str().unwrap();
    assert!(url.contains("VideoBitrate=308000"), "{url}");
}

#[tokio::test]
async fn webm_needs_every_stream_to_be_webm() {
    let h = TestHarness::new("pbi_webm_strict").await;
    let (token, _) = h.complete_setup_and_login().await;
    let webm = json!({ "DeviceProfile": { "DirectPlayProfiles": [{ "Container": "webm", "Type": "Video" }] } });
    let vp9 = stream("vp9", "Video", 0, true);
    let opus = stream("opus", "Audio", 1, true);
    put(&h, MKV, "Movie", "matroska", vec![vp9.clone(), opus.clone()]).await;
    assert_eq!(info(&h, &token, MKV, "", Some(webm.clone())).await["SupportsDirectPlay"], true);
    // An extra AC-3 track, or an embedded subtitle, makes it Matroska.
    put(&h, MKV, "Movie", "matroska", vec![vp9.clone(), opus.clone(), stream("ac3", "Audio", 2, false)]).await;
    assert_eq!(info(&h, &token, MKV, "", Some(webm.clone())).await["SupportsDirectPlay"], false);
    put(&h, MKV, "Movie", "matroska", vec![vp9, opus, stream("subrip", "Subtitle", 2, false)]).await;
    assert_eq!(info(&h, &token, MKV, "", Some(webm)).await["SupportsDirectPlay"], false);
}

#[tokio::test]
async fn stream_copy_flags_reach_the_transcoding_url() {
    let h = TestHarness::new("pbi_copy_flags").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MKV, "matroska", "hevc", &["aac"]).await;
    let url = |s: &Value| s["TranscodingUrl"].as_str().unwrap().to_string();
    let plain = url(&info(&h, &token, MKV, "", Some(chrome())).await);
    assert!(!plain.contains("StreamCopy"), "{plain}");
    let both = url(&info(&h, &token, MKV, "?AllowVideoStreamCopy=false&allowAudioStreamCopy=false", Some(chrome())).await);
    assert!(both.contains("&allowVideoStreamCopy=false") && both.contains("&allowAudioStreamCopy=false"), "{both}");
    let mut body = chrome();
    body["AllowVideoStreamCopy"] = json!(false);
    let video = url(&info(&h, &token, MKV, "", Some(body)).await);
    assert!(video.contains("&allowVideoStreamCopy=false") && !video.contains("allowAudioStreamCopy"), "{video}");
    // `true` adds nothing.
    let t = url(&info(&h, &token, MKV, "?AllowVideoStreamCopy=true", Some(chrome())).await);
    assert!(!t.contains("StreamCopy"), "{t}");

    // The master playlist hands the flags on to the variant playlist.
    let (st, master) = h.json_req(Method::GET, &both, None, None).await;
    assert_eq!(st, StatusCode::OK);
    let master = master.as_str().unwrap().to_string();
    let variant = master.lines().find(|l| l.contains("main.m3u8")).unwrap();
    assert!(variant.contains("allowVideoStreamCopy=false") && variant.contains("allowAudioStreamCopy=false"), "{variant}");
}

#[tokio::test]
async fn disallowed_video_stream_copy_is_no_direct_stream() {
    let h = TestHarness::new("pbi_no_copy").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mov", "h264", &["aac"]).await;
    let body = json!({
        "EnableDirectPlay": false, "AllowVideoStreamCopy": false,
        "DeviceProfile": chrome()["DeviceProfile"].clone()
    });
    let s = info(&h, &token, MP4, "", Some(body.clone())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert_eq!(s["SupportsDirectStream"], false);
    // An audio item cannot be transcoded, so its file stays playable.
    media(&h, MKV, "Audio", "mp3", None, &["mp3"]).await;
    let s = info(&h, &token, MKV, "", Some(body)).await;
    assert_eq!(s["SupportsTranscoding"], false);
    assert_eq!(s["SupportsDirectStream"], true);
}
