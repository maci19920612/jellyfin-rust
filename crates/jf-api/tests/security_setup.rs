mod common;

use std::net::IpAddr;

use axum::body::Body;
use futures::future::join_all;
use http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};

use common::TestHarness;

const TOKEN: &str = "test-setup-token";

fn user_req(token: Option<&str>, proxied: bool) -> Request<Body> {
    named_user_req("admin", token, proxied)
}

fn named_user_req(name: &str, token: Option<&str>, proxied: bool) -> Request<Body> {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri("/Startup/User")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        b = b.header("X-Jellyfin-Setup-Token", t);
    }
    if proxied {
        b = b.header("X-Forwarded-For", "203.0.113.9");
    }
    b.body(Body::from(
        json!({ "Name": name, "Password": "secret" }).to_string(),
    ))
    .unwrap()
}

fn folder_req(token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri("/Library/VirtualFolders?name=Movies");
    if let Some(t) = token {
        b = b.header("X-Jellyfin-Setup-Token", t);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn complete_refused_without_admin() {
    let h = TestHarness::new("setup_complete_noadmin").await;
    let (st, _) = h
        .json_req(Method::POST, "/Startup/Complete", None, None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(!h.state.db.is_startup_wizard_completed().await.unwrap());
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Startup/User",
            None,
            Some(json!({ "Name": "admin", "Password": "secret" })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = h
        .json_req(Method::POST, "/Startup/Complete", None, None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn concurrent_startup_users_create_one_admin() {
    let h = TestHarness::new("setup_concurrent").await;
    // Distinct names so the UNIQUE(name) constraint cannot mask a race.
    let results = join_all(
        (0..10).map(|i| h.send(named_user_req(&format!("admin{i}"), None, false))),
    )
    .await;
    let ok = results.iter().filter(|(s, _, _)| s.is_success()).count();
    assert_eq!(ok, 1, "exactly one request may create the admin");
    for (s, _, _) in results.iter().filter(|(s, _, _)| !s.is_success()) {
        assert_eq!(*s, StatusCode::FORBIDDEN);
    }
    let users = h.state.db.list_users().await.unwrap();
    assert_eq!(users.iter().filter(|u| u.is_admin).count(), 1);
    assert_eq!(users.len(), 1);
}

#[tokio::test]
async fn remote_wizard_requires_token() {
    let h = TestHarness::new_with_setup_token("setup_remote", TOKEN).await;
    let ip: IpAddr = "192.168.1.50".parse().unwrap();

    let (st, _, _) = h.send_from(user_req(None, false), ip).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = h.send_from(user_req(Some("wrong"), false), ip).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = h.send_from(folder_req(None), ip).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(h.state.db.list_users().await.unwrap().is_empty());

    let (st, _, _) = h.send_from(folder_req(Some(TOKEN)), ip).await;
    assert!(st.is_success(), "got {st}");
    let (st, _, _) = h.send_from(user_req(Some(TOKEN), false), ip).await;
    assert!(st.is_success(), "got {st}");
}

#[tokio::test]
async fn remote_wizard_without_configured_token_is_refused() {
    let h = TestHarness::new("setup_remote_notoken").await;
    let ip: IpAddr = "192.168.1.50".parse().unwrap();
    let (st, _, _) = h.send_from(user_req(Some("anything"), false), ip).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn wizard_via_local_proxy_requires_token() {
    let h = TestHarness::new_with_setup_token("setup_proxy", TOKEN).await;
    let (st, _, _) = h.send(user_req(None, true)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = h.send(user_req(Some(TOKEN), true)).await;
    assert!(st.is_success(), "got {st}");
}

#[tokio::test]
async fn local_wizard_needs_no_token() {
    let h = TestHarness::new_with_setup_token("setup_local", TOKEN).await;
    let (st, _, _) = h.send(user_req(None, false)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn public_info_reports_token_requirement() {
    let h = TestHarness::new_with_setup_token("setup_info", TOKEN).await;
    let get = || {
        Request::builder()
            .uri("/System/Info/Public")
            .body(Body::empty())
            .unwrap()
    };
    let ip: IpAddr = "192.168.1.50".parse().unwrap();
    let (_, _, b) = h.send_from(get(), ip).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["SetupTokenRequired"], true);
    let (_, _, b) = h.send(get()).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["SetupTokenRequired"], false);

    h.complete_setup_and_login().await;
    let (_, _, b) = h.send_from(get(), ip).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["SetupTokenRequired"], false);
}
