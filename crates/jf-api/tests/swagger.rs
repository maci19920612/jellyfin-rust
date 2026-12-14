//! The OpenAPI spec and the Swagger UI, which debug builds serve (`cargo test` builds are
//! debug builds).

#![cfg(debug_assertions)]

mod common;

use axum::body::Body;
use common::TestHarness;
use http::{header, Method, Request, StatusCode};

async fn get(h: &TestHarness, uri: &str) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    h.send(Request::builder().method(Method::GET).uri(uri).body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn serves_the_openapi_spec_without_sign_in() {
    let h = TestHarness::new("swagger_spec").await;
    let (st, headers, body) = get(&h, "/api-docs/openapi.json").await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("application/json"));
    let spec: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(spec["openapi"].as_str().unwrap().starts_with("3."));
    let op = &spec["paths"]["/Items/{item_id}/PlaybackInfo"]["post"];
    assert_eq!(op["security"][0]["token"], serde_json::json!([]));
    assert!(spec["components"]["securitySchemes"]["token"].is_object());
    assert!(spec["components"]["schemas"]["BaseItemDto"].is_object());
}

#[tokio::test]
async fn serves_the_swagger_ui() {
    let h = TestHarness::new("swagger_ui").await;
    let (st, headers, _) = get(&h, "/swagger").await;
    assert!(st.is_redirection(), "{st}");
    assert_eq!(headers[header::LOCATION], "/swagger/");
    let (st, headers, body) = get(&h, "/swagger/").await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert!(String::from_utf8_lossy(&body).contains("swagger-ui"));
    let (st, _, body) = get(&h, "/swagger/swagger-initializer.js").await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("/api-docs/openapi.json"));
}
