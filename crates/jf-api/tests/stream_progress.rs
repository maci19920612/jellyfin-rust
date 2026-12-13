//! `GET /Videos/{id}/StreamProgress`: how far an fMP4 stream of the caller's play session has
//! been sent, for the web player's loaded bar.

mod common;

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use futures::StreamExt;
use http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use common::{ffmpeg_bin, mk_item_row, ScratchDir, TestHarness};

fn get(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header("X-Emby-Token", token)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .unwrap()
}

/// Item `clip1`: 20 s of H.264 with a keyframe on every frame (a fragment per frame when
/// remuxed) and AAC, in a library of its own. Keep the returned directory while the test runs.
async fn add_clip(h: &TestHarness, name: &str) -> ScratchDir {
    let media_dir = ScratchDir::new(name);
    let clip = media_dir.path().join("clip.mkv");
    let status = std::process::Command::new(ffmpeg_bin())
        .args([
            "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=20:size=320x240:rate=25", "-f", "lavfi",
            "-i", "sine=frequency=440:duration=20", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-g", "1", "-c:a", "aac", "-shortest",
        ])
        .arg(&clip)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media_dir.path().to_string_lossy().to_string()])
        .await
        .unwrap();
    let probed = jf_media::probe_file(&clip).await.unwrap();
    let mut item = mk_item_row("clip1", &lib.id, "Movie", "Clip");
    item.path = Some(clip.to_string_lossy().to_string());
    item.container = probed.container;
    item.media_streams_json = serde_json::to_string(&probed.streams).unwrap();
    h.state.db.upsert_item(&item).await.unwrap();
    media_dir
}

async fn progress(h: &TestHarness, token: &str, session: &str) -> (StatusCode, Value) {
    h.json_req(Method::GET, &format!("/Videos/clip1/StreamProgress?playSessionId={session}"), Some(token), None)
        .await
}

#[tokio::test]
async fn an_fmp4_stream_reports_how_far_it_has_been_sent() {
    let h = TestHarness::new("stream_progress").await;
    let (admin, _) = h.complete_setup_and_login().await;
    let _media = add_clip(&h, "stream_progress").await;
    assert_eq!(progress(&h, &admin, "ps1").await.0, StatusCode::NOT_FOUND, "no stream yet");

    let resp = h.app.clone().oneshot(get("/Videos/clip1/transcode.mp4?playSessionId=ps1", &admin)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();

    // It grows as the response is read.
    let mut seen = Vec::new();
    while seen.last().copied().unwrap_or(0.0) < 2.0 {
        body.next().await.expect("more of the stream").unwrap();
        let (st, v) = progress(&h, &admin, "ps1").await;
        assert_eq!(st, StatusCode::OK, "{v}");
        if let Some(sent) = v["SentSeconds"].as_f64() {
            seen.push(sent);
        }
    }
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert!(seen.len() > 3, "a value per fragment read: {seen:?}");

    // Only for the user whose stream it is.
    let (st, _) = h
        .json_req(Method::POST, "/Users/New", Some(&admin), Some(json!({ "Name": "bob", "Password": "good-pw" })))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, auth) = h
        .json_req(Method::POST, "/Users/AuthenticateByName", None, Some(json!({ "Username": "bob", "Pw": "good-pw" })))
        .await;
    let bob = auth["AccessToken"].as_str().unwrap().to_string();
    assert_eq!(progress(&h, &bob, "ps1").await.0, StatusCode::NOT_FOUND);

    // A response that is gone reports nothing.
    drop(body);
    assert_eq!(progress(&h, &admin, "ps1").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_stream_without_a_play_session_is_not_tracked() {
    let h = TestHarness::new("stream_progress_none").await;
    let (admin, _) = h.complete_setup_and_login().await;
    let _media = add_clip(&h, "stream_progress_none").await;
    let resp = h.app.clone().oneshot(get("/Videos/clip1/transcode.mp4", &admin)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();
    body.next().await.expect("some of the stream").unwrap();
    assert_eq!(progress(&h, &admin, "").await.0, StatusCode::NOT_FOUND);
}
