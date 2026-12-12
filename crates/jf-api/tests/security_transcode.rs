mod common;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use http::{header, Method, Request, StatusCode};
use jf_api::build_router;
use jf_media::TranscodeLimits;
use serde_json::{json, Value};
use tower::ServiceExt;

use common::{ffmpeg_bin, mk_item_row, ScratchDir, TestHarness};

/// Writes a 20 s H.264 + AAC clip with a keyframe on every frame. Remuxed to fMP4 that is one
/// fragment per frame, more than the stream channel buffers, so a stream nobody reads keeps
/// its slot. An HLS transcode of it with `max_ahead_segments: 1` stops after two of its five
/// segments to wait for the player, so it keeps its slot too.
fn make_blocking_clip(path: &std::path::Path) {
    let status = std::process::Command::new(ffmpeg_bin())
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=20:size=320x240:rate=25",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=20",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "1",
            "-c:a", "aac", "-shortest",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
}

fn get(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header("X-Emby-Token", token)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .unwrap()
}

/// A `503` with `Retry-After` whose message names the setting of the limit that refused it.
fn assert_busy(status: StatusCode, headers: &http::HeaderMap, body: &[u8], limit: &str, what: &str) {
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{what}");
    assert_eq!(
        headers
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("10"),
        "{what}"
    );
    let v: Value = serde_json::from_slice(body).expect("JSON error body");
    let msg = v["error"].as_str().expect("an error message");
    assert!(
        msg.starts_with("Transcode limit reached: ") && msg.contains(&format!("({limit})")),
        "{what}: {msg}"
    );
}

/// `GET /Videos/TranscodeLimits` as the user of `token`.
async fn limits_of(h: &TestHarness, token: &str) -> (StatusCode, Value) {
    h.json_req(Method::GET, "/Videos/TranscodeLimits", Some(token), None)
        .await
}

/// Adds user `name` and signs them in.
async fn add_user(h: &TestHarness, admin_tok: &str, name: &str) -> String {
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(admin_tok),
            Some(json!({ "Name": name, "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, auth) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": name, "Pw": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    auth["AccessToken"].as_str().unwrap().to_string()
}

/// Adds item `clip1`, a [`make_blocking_clip`] in a library of its own. Keep the returned
/// directory while the test runs.
async fn add_clip(h: &TestHarness, name: &str) -> ScratchDir {
    let media_dir = ScratchDir::new(name);
    let media = media_dir.path();
    let clip = media.join("clip.mkv");
    make_blocking_clip(&clip);
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media.to_string_lossy().to_string()])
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

#[tokio::test]
async fn per_user_limit_refuses_instead_of_stopping_a_session_in_use() {
    let mut h = TestHarness::new("transcode_per_user").await;
    h.state = h.state.clone().with_transcode_limits(TranscodeLimits {
        per_user: 1,
        max_ahead_segments: 1,
        slot_wait: Duration::from_millis(200),
        ..Default::default()
    });
    h.app = build_router(h.state.clone());
    let (admin_tok, _) = h.complete_setup_and_login().await;
    let bob_tok = add_user(&h, &admin_tok, "bob").await;
    let _media = add_clip(&h, "transcode_per_user").await;

    // The admin's player plays session a1.
    let (st, _, _) = h.send(get("/Videos/clip1/hls/a1/main.m3u8", &admin_tok)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = h.send(get("/Videos/clip1/hls/a1/seg_00000.ts", &admin_tok)).await;
    assert_eq!(st, StatusCode::OK);

    // A second session of the admin's does not stop it: it waits, then gets a 503 that names
    // the limit, and a1 plays on.
    let (st, headers, body) = h.send(get("/Videos/clip1/hls/a2/main.m3u8", &admin_tok)).await;
    assert_busy(st, &headers, &body, "max_transcodes_per_user", "second HLS session");
    let (st, _, _) = h.send(get("/Videos/clip1/hls/a1/seg_00000.ts", &admin_tok)).await;
    assert_eq!(st, StatusCode::OK, "the session in use was stopped");

    // Another user is not held back by the admin's limit.
    let (st, _, _) = h.send(get("/Videos/clip1/hls/b1/main.m3u8", &bob_tok)).await;
    assert_eq!(st, StatusCode::OK);

    h.state.transcode.cleanup_all().await;
}

#[tokio::test]
async fn busy_returns_503_with_retry_after() {
    let mut h = TestHarness::new("transcode_busy").await;
    h.state = h.state.clone().with_transcode_limits(TranscodeLimits {
        global: 1,
        remux_global: 1,
        max_ahead_segments: 1,
        slot_wait: Duration::from_millis(200),
        ..Default::default()
    });
    h.app = build_router(h.state.clone());
    let (admin_tok, _) = h.complete_setup_and_login().await;
    let bob_tok = add_user(&h, &admin_tok, "bob").await;
    let _media = add_clip(&h, "transcode_busy").await;

    // The admin takes the only remux slot (the clip's H.264 is copied) and keeps the stream
    // open without reading it.
    let held = h
        .app
        .clone()
        .oneshot(get("/Videos/clip1/transcode.mp4", &admin_tok))
        .await
        .unwrap();
    assert_eq!(held.status(), StatusCode::OK);

    let (st, v) = limits_of(&h, &admin_tok).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        v["Remuxes"],
        json!({ "Running": 1, "MaxPerUser": 6, "Max": 1, "CanStart": false })
    );
    assert_eq!(
        v["Transcodes"],
        json!({ "Running": 0, "MaxPerUser": 3, "Max": 1, "CanStart": true })
    );
    assert!(v.get("LastRefusal").is_none(), "{v}");

    // Bob waits for a slot, then gets a clean 503.
    let started = Instant::now();
    let (st, headers, body) = h.send(get("/Videos/clip1/transcode.mp4", &bob_tok)).await;
    assert_busy(st, &headers, &body, "max_remuxes", "fMP4 remux");
    assert!(started.elapsed() < Duration::from_secs(5));
    // His player, which only sees its stream fail, can ask why.
    let (st, v) = limits_of(&h, &bob_tok).await;
    assert_eq!(st, StatusCode::OK);
    let refusal = &v["LastRefusal"];
    assert_eq!(refusal["Limit"], json!("max_remuxes"), "{v}");
    assert_eq!((&refusal["Max"], &refusal["PerUser"]), (&json!(1), &json!(false)));
    let ago = refusal["SecondsAgo"].as_f64().expect("SecondsAgo");
    assert!((0.0..5.0).contains(&ago), "{ago}");
    assert_eq!(v["Remuxes"]["Running"], json!(0));
    assert!(limits_of(&h, &admin_tok).await.1.get("LastRefusal").is_none());
    let (st, _) = h.json_req(Method::GET, "/Videos/TranscodeLimits", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // A remux holds no transcode slot: Bob's HLS session gets the only one, and keeps it while
    // its transcode waits for Bob's player.
    let (st, _, _) = h
        .send(get("/Videos/clip1/hls/bobsession1/main.m3u8", &bob_tok))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, headers, body) = h
        .send(get("/Videos/clip1/hls/adminsession1/main.m3u8", &admin_tok))
        .await;
    assert_busy(st, &headers, &body, "max_transcodes", "HLS");
    let (_, v) = limits_of(&h, &admin_tok).await;
    assert_eq!(v["LastRefusal"]["Limit"], json!("max_transcodes"), "{v}");
    // An fMP4 stream that encodes the video takes a transcode slot as well.
    let (st, headers, body) = h
        .send(get("/Videos/clip1/transcode.mp4?maxHeight=144", &admin_tok))
        .await;
    assert_busy(st, &headers, &body, "max_transcodes", "fMP4 transcode");

    // Direct play is not a transcode and is not limited.
    let (st, _, _) = h.send(get("/Videos/clip1/stream", &bob_tok)).await;
    assert_eq!(st, StatusCode::OK);

    h.state.transcode.cleanup_all().await;
    drop(held);
}

#[cfg(unix)]
#[tokio::test]
async fn hls_session_symlinks_are_not_served() {
    let h = TestHarness::new("transcode_symlink").await;
    let (admin_tok, _) = h.complete_setup_and_login().await;
    let media = h.tmp_dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let clip = media.join("clip.mkv");
    std::fs::write(&clip, b"not played here").unwrap();
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media.to_string_lossy().to_string()])
        .await
        .unwrap();
    let mut item = mk_item_row("clip1", &lib.id, "Movie", "Clip");
    item.path = Some(clip.to_string_lossy().to_string());
    h.state.db.upsert_item(&item).await.unwrap();

    // A media worker writes the session directory. One that was compromised could leave
    // symlinks there to files the server can read.
    let secret = h.tmp_dir.join("secret.txt");
    std::fs::write(&secret, "server secret").unwrap();
    let session = h.state.transcode.base_dir().join("planted1");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(session.join("seg_00000.ts"), b"segment bytes").unwrap();
    std::fs::write(session.join("alt.m3u8"), "#EXTM3U\n").unwrap();
    std::os::unix::fs::symlink(&secret, session.join("seg_00001.ts")).unwrap();
    std::os::unix::fs::symlink(&secret, session.join("link.m3u8")).unwrap();

    let (st, _, body) = h
        .send(get("/Videos/clip1/hls/planted1/seg_00000.ts", &admin_tok))
        .await;
    assert_eq!(
        (st, body.as_slice()),
        (StatusCode::OK, &b"segment bytes"[..])
    );
    let (st, _, _) = h
        .send(get("/Videos/clip1/hls/planted1/alt.m3u8", &admin_tok))
        .await;
    assert_eq!(st, StatusCode::OK);

    for name in ["seg_00001.ts", "link.m3u8"] {
        let (st, _, body) = h
            .send(get(
                &format!("/Videos/clip1/hls/planted1/{name}"),
                &admin_tok,
            ))
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{name}");
        assert!(
            !String::from_utf8_lossy(&body).contains("server secret"),
            "{name} served the symlink's target"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn thumbnail_symlinks_are_not_served() {
    let h = TestHarness::new("thumb_symlink").await;
    let (admin_tok, _) = h.complete_setup_and_login().await;
    let lib = h
        .state
        .db
        .create_library("Shows", "tvshows", &[])
        .await
        .unwrap();
    // Episodes without a file: no remote artwork lookup and no new thumbnail.
    for id in ["ep1", "ep2"] {
        let item = mk_item_row(id, &lib.id, "Episode", id);
        h.state.db.upsert_item(&item).await.unwrap();
    }
    // Media workers write the thumbnails. A compromised one could leave a symlink instead.
    let thumbs = h.tmp_dir.join("thumbs");
    std::fs::create_dir_all(&thumbs).unwrap();
    std::fs::write(thumbs.join("ep1.jpg"), b"thumbnail bytes").unwrap();
    let secret = h.tmp_dir.join("secret.txt");
    std::fs::write(&secret, "server secret").unwrap();
    std::os::unix::fs::symlink(&secret, thumbs.join("ep2.jpg")).unwrap();

    let (st, _, body) = h.send(get("/Items/ep1/Images/Primary", &admin_tok)).await;
    assert_eq!(
        (st, body.as_slice()),
        (StatusCode::OK, &b"thumbnail bytes"[..])
    );
    for uri in [
        "/Items/ep2/Images/Primary",
        "/Items/ep2/Images/Primary?maxWidth=100",
    ] {
        let (st, _, body) = h.send(get(uri, &admin_tok)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            !String::from_utf8_lossy(&body).contains("server secret"),
            "{uri} served the symlink's target"
        );
    }
}
