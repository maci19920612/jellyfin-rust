mod common;

use std::net::IpAddr;

use axum::body::Body;
use futures::future::join_all;
use http::{header, Method, Request, StatusCode};
use serde_json::json;

use common::TestHarness;

fn login_req(user: &str, pw: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "Username": user, "Pw": pw }).to_string()))
        .unwrap()
}

#[tokio::test]
async fn concurrent_bad_logins_are_capped() {
    let h = TestHarness::new("login_cap").await;
    jf_auth::create_user(&h.state.db, "alice", "right-pw", false)
        .await
        .unwrap();
    let ip_a: IpAddr = "192.0.2.10".parse().unwrap();
    let ip_b: IpAddr = "198.51.100.20".parse().unwrap();

    let results = join_all((0..30).map(|_| h.send_from(login_req("alice", "wrong"), ip_a))).await;
    let n401 = results
        .iter()
        .filter(|(s, _, _)| *s == StatusCode::UNAUTHORIZED)
        .count();
    let n429 = results
        .iter()
        .filter(|(s, hd, _)| *s == StatusCode::TOO_MANY_REQUESTS && hd.contains_key("retry-after"))
        .count();
    assert_eq!(n401, 10);
    assert_eq!(n429, 20);

    let (st, _, _) = h.send_from(login_req("alice", "right-pw"), ip_b).await;
    assert_eq!(st, StatusCode::OK);
}
