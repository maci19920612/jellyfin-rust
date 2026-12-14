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
    let lib = match h.state.db.get_library_by_name("Movies").await.unwrap() {
        Some(lib) => lib,
        None => h.state.db.create_library("Movies", "movies", &[]).await.unwrap(),
    };
    let mut streams = vec![stream(video, "Video", 0, true)];
    for (i, a) in audio.iter().enumerate() {
        streams.push(stream(a, "Audio", 1 + i as i32, i == 0));
    }
    let item = ItemRow {
        id: id.into(),
        library_id: lib.id,
        item_type: "Movie".into(),
        name: format!("Movie {id}"),
        sort_name: format!("movie {id}"),
        path: Some(format!("/nowhere/{id}.{container}")),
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
    movie(&h, MKV, "mkv", "hevc", &["ac3"]).await;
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
    movie(&h, MKV, "mkv", "h264", &["aac"]).await;
    movie(&h, MP4, "mp4", "h264", &["aac"]).await;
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
    movie(&h, MKV, "mkv", "hevc", &["aac"]).await; // video codec
    movie(&h, MP4, "mp4", "h264", &["ac3"]).await; // audio codec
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
    movie(&h, MP4, "mp4", "h264", &["aac", "ac3"]).await;
    assert_eq!(info(&h, &token, MP4, "", Some(chrome())).await["SupportsDirectPlay"], true);
    let s = info(&h, &token, MP4, "?AudioStreamIndex=2", Some(chrome())).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    assert!(s["TranscodingUrl"].as_str().unwrap().contains("AudioStreamIndex=2"));
}

#[tokio::test]
async fn enable_direct_play_false() {
    let h = TestHarness::new("pbi_disabled").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie(&h, MP4, "mp4", "h264", &["aac"]).await;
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
    movie(&h, MP4, "mp4", "h264", &["aac"]).await; // 800 kbit/s
    assert_eq!(info(&h, &token, MP4, "?MaxStreamingBitrate=900000", Some(chrome())).await["SupportsDirectPlay"], true);
    assert_eq!(info(&h, &token, MP4, "?MaxStreamingBitrate=500000", Some(chrome())).await["SupportsDirectPlay"], false);
    let s = info(&h, &token, MP4, "", Some(json!({ "MaxStreamingBitrate": 500000 }))).await;
    assert_eq!(s["SupportsDirectPlay"], false);
    let mut profile = chrome();
    profile["DeviceProfile"]["MaxStreamingBitrate"] = json!(500000);
    assert_eq!(info(&h, &token, MP4, "", Some(profile)).await["SupportsDirectPlay"], false);
}
