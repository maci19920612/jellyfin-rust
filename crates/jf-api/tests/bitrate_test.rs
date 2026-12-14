//! `GET /Playback/BitrateTest`: the download jellyfin-web times to pick its maximum bitrate.

mod common;

use axum::body::Body;
use common::TestHarness;
use http::{header, Method, Request, StatusCode};

async fn get(h: &TestHarness, uri: &str, token: Option<&str>) -> (StatusCode, usize) {
    let mut b = Request::builder().method(Method::GET).uri(uri);
    if let Some(t) = token {
        b = b.header("X-Emby-Token", t);
    }
    let (st, _, body) = h.send(b.body(Body::empty()).unwrap()).await;
    (st, body.len())
}

#[tokio::test]
async fn bitrate_test_sends_the_size_asked() {
    let h = TestHarness::new("bitrate_test").await;
    let (token, _) = h.complete_setup_and_login().await;
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=500000", Some(&token)).await, (StatusCode::OK, 500_000));
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=0", Some(&token)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=100000001", Some(&token)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&h, "/Playback/BitrateTest", Some(&token)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=1000", None).await.0, StatusCode::UNAUTHORIZED);
    let _ = header::CONTENT_TYPE;
}
