//! HLS streams whose playlist lists the whole item: `master.m3u8` without a start position, or
//! with `wholeItem=true`.

mod common;

use axum::body::Body;
use common::{ffmpeg_bin, mk_item_row, ScratchDir, TestHarness};
use http::{Method, Request, StatusCode};
use serde_json::json;

/// A minute of H.264 with a keyframe every 3 s: copied, its segments start every 6 s.
fn make_clip(path: &std::path::Path) {
    let status = std::process::Command::new(ffmpeg_bin())
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=60:size=320x240:rate=25",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=60",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "75",
            "-c:a", "aac", "-shortest",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
}

/// Items `clip1`, and `endless`, the same file without a known length.
async fn add_items(h: &TestHarness, name: &str) -> ScratchDir {
    let media_dir = ScratchDir::new(name);
    let clip = media_dir.path().join("clip.mkv");
    make_clip(&clip);
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media_dir.path().to_string_lossy().to_string()])
        .await
        .unwrap();
    let probed = jf_media::probe_file(&clip).await.unwrap();
    for (id, runtime) in [("clip1", Some(600_000_000)), ("endless", None)] {
        let mut item = mk_item_row(id, &lib.id, "Movie", id);
        // An item is known by its path.
        let path = media_dir.path().join(format!("{id}.mkv"));
        std::fs::copy(&clip, &path).unwrap();
        item.path = Some(path.to_string_lossy().to_string());
        item.container = probed.container.clone();
        item.runtime_ticks = runtime;
        item.media_streams_json = serde_json::to_string(&probed.streams).unwrap();
        h.state.db.upsert_item(&item).await.unwrap();
    }
    media_dir
}

/// Fetches `uri` as a player does: with nothing but the URL.
async fn fetch(h: &TestHarness, uri: &str) -> (StatusCode, String) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let (status, _, body) = h.send(req).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn stream_token(h: &TestHarness, item: &str, token: &str) -> String {
    let uri = format!("/Items/{item}/StreamToken");
    let (st, v) = h.json_req(Method::POST, &uri, Some(token), None).await;
    assert_eq!(st, StatusCode::OK);
    v["StreamToken"].as_str().unwrap().to_string()
}

/// The media playlist of `item` that `master.m3u8` with `query` leads to.
async fn playlist(h: &TestHarness, item: &str, session: &str, query: &str, token: &str) -> String {
    let token = stream_token(h, item, token).await;
    let uri = format!("/Videos/{item}/master.m3u8?stream_token={token}&playSessionId={session}{query}");
    let (st, master) = fetch(h, &uri).await;
    assert_eq!(st, StatusCode::OK, "{master}");
    let main = master.lines().find(|l| l.starts_with("/Videos/")).expect("a variant");
    let (st, playlist) = fetch(h, main).await;
    assert_eq!(st, StatusCode::OK, "{playlist}");
    playlist
}

fn segments(playlist: &str) -> Vec<&str> {
    playlist.lines().filter(|l| l.starts_with("seg_")).collect()
}

async fn running(h: &TestHarness, token: &str) -> serde_json::Value {
    let (_, v) = h.json_req(Method::GET, "/Videos/TranscodeLimits", Some(token), None).await;
    v["Transcodes"]["Running"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_playlist_of_a_whole_item_never_changes_and_every_segment_can_be_had() {
    let h = TestHarness::new("hls_whole").await;
    let (token, _) = h.complete_setup_and_login().await;
    let _media = add_items(&h, "hls_whole").await;

    let whole = playlist(&h, "clip1", "s1", "", &token).await;
    // An EVENT playlist that stays the same for a while ends playback in Apple's player.
    assert!(whole.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"), "{whole}");
    assert!(whole.ends_with("#EXT-X-ENDLIST\n"), "{whole}");
    assert!(!whole.contains("#EXT-X-START"), "{whole}");
    let lengths: Vec<f64> = whole
        .lines()
        .filter_map(|l| l.strip_prefix("#EXTINF:")?.strip_suffix(',')?.parse().ok())
        .collect();
    assert!((lengths.iter().sum::<f64>() - 60.0).abs() < 0.001, "{lengths:?}");
    assert!(lengths.iter().all(|l| (l - 6.0).abs() < 0.05), "{lengths:?}");
    let all = segments(&whole);
    assert_eq!(all.len(), 10, "{whole}");

    // The end, the start and the middle, in one session and with one job at a time.
    for index in [9, 0, 5] {
        let (st, body) = fetch(&h, &format!("/Videos/clip1/hls/s1/{}", all[index])).await;
        assert_eq!(st, StatusCode::OK, "{index}: {body}");
        assert!(body.starts_with('G'), "{index} is no MPEG-TS");
    }
    let beyond = all[9].replace("seg_00009", "seg_00010");
    let (st, _) = fetch(&h, &format!("/Videos/clip1/hls/s1/{beyond}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A session is still one item's.
    let other = stream_token(&h, "endless", &token).await;
    let uri = format!("/Videos/endless/hls/s1/seg_00000.ts?stream_token={other}");
    assert_eq!(fetch(&h, &uri).await.0, StatusCode::NOT_FOUND);

    // Once its player has left, a request that was still on its way starts nothing.
    let stop = "/Videos/ActiveEncodings?playSessionId=s1";
    let (st, _) = h.json_req(Method::DELETE, stop, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = fetch(&h, &format!("/Videos/clip1/hls/s1/{}", all[7])).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(running(&h, &token).await, json!(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_position_keeps_the_whole_item_only_if_asked_to() {
    let h = TestHarness::new("hls_start").await;
    let (token, _) = h.complete_setup_and_login().await;
    let _media = add_items(&h, "hls_start").await;

    let resumed = playlist(&h, "clip1", "s1", "&startTimeTicks=310000000&wholeItem=true", &token).await;
    assert!(resumed.contains("#EXT-X-START:TIME-OFFSET=31.000,PRECISE=YES\n"), "{resumed}");
    assert_eq!(segments(&resumed).len(), 10, "{resumed}");
    // The job went straight there.
    let (st, _) = fetch(&h, &format!("/Videos/clip1/hls/s1/{}", segments(&resumed)[5])).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!h.state.transcode.base_dir().join("s1/seg_00000.ts").exists());

    // As before for clients that count on a stream that begins at the position.
    let from_there = playlist(&h, "clip1", "s2", "&startTimeTicks=310000000", &token).await;
    assert!(from_there.contains("#EXT-X-PLAYLIST-TYPE:EVENT\n"), "{from_there}");
    assert!(!from_there.contains("#EXT-X-START"), "{from_there}");

    // Nobody knows what to list.
    for query in ["", "&wholeItem=true"] {
        let session = format!("s3{}", query.len());
        let growing = playlist(&h, "endless", &session, query, &token).await;
        assert!(growing.contains("#EXT-X-PLAYLIST-TYPE:EVENT\n"), "{growing}");
    }
    h.state.transcode.cleanup_all().await;
}
