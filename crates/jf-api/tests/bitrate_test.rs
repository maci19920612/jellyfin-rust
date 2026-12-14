//! `GET /Playback/BitrateTest`: the download jellyfin-web times to pick its maximum bitrate.

mod common;

use axum::body::Body;
use common::TestHarness;
use http::{header, Method, Request, StatusCode};

async fn get(h: &TestHarness, uri: &str, token: Option<&str>) -> (StatusCode, usize) {
    let (st, _, len) = get_with_type(h, uri, token).await;
    (st, len)
}

async fn get_with_type(h: &TestHarness, uri: &str, token: Option<&str>) -> (StatusCode, Option<String>, usize) {
    let mut b = Request::builder().method(Method::GET).uri(uri);
    if let Some(t) = token {
        b = b.header("X-Emby-Token", t);
    }
    let (st, headers, body) = h.send(b.body(Body::empty()).unwrap()).await;
    let ty = headers.get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_string());
    (st, ty, body.len())
}

#[tokio::test]
async fn bitrate_test_sends_the_size_asked() {
    let h = TestHarness::new("bitrate_test").await;
    let (token, _) = h.complete_setup_and_login().await;
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=500000", Some(&token)).await, (StatusCode::OK, 500_000));
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=0", Some(&token)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=100000001", Some(&token)).await.0, StatusCode::BAD_REQUEST);
    // Upstream sends 102400 bytes when no size is asked.
    assert_eq!(get(&h, "/Playback/BitrateTest", Some(&token)).await, (StatusCode::OK, 102_400));
    let (_, ty, _) = get_with_type(&h, "/Playback/BitrateTest?Size=1000", Some(&token)).await;
    assert_eq!(ty.as_deref(), Some("application/octet-stream"));
    assert_eq!(get(&h, "/Playback/BitrateTest?Size=1000", None).await.0, StatusCode::UNAUTHORIZED);
}
