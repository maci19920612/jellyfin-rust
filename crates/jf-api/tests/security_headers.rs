mod common;

use axum::body::Body;
use http::{header, Method, Request, StatusCode};

use common::TestHarness;

#[tokio::test]
async fn csp_connect_src_is_self() {
    let h = TestHarness::new("csp_connect_src").await;
    let req = Request::builder()
        .method(Method::GET)
        .uri("/System/Info/Public")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = h.send(req).await;
    assert_eq!(status, StatusCode::OK);
    let csp = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .expect("CSP header present")
        .to_str()
        .unwrap();
    assert!(csp.contains("connect-src 'self';"), "csp: {csp}");
    assert!(!csp.contains("ws:"), "csp: {csp}");
    assert!(!csp.contains("wss:"), "csp: {csp}");
    assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval' https://www.gstatic.com;"));
}
