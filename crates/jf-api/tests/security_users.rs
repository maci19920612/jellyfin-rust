mod common;

use std::net::IpAddr;

use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};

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
async fn new_user_requires_password() {
    let h = TestHarness::new("users_new_pw").await;
    let (tok, _) = h.complete_setup_and_login().await;

    for body in [
        json!({ "Name": "bob" }),
        json!({ "Name": "bob", "Password": "" }),
        json!({ "Name": "bob", "Password": "  " }),
    ] {
        let (st, _) = h
            .json_req(Method::POST, "/Users/New", Some(&tok), Some(body))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&tok),
            Some(json!({ "Name": "bob", "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn password_change_rejects_empty() {
    let h = TestHarness::new("users_change_empty").await;
    let (tok, uid) = h.complete_setup_and_login().await;
    for new_pw in ["", "   "] {
        let (st, _) = h
            .json_req(
                Method::POST,
                &format!("/Users/{uid}/Password"),
                Some(&tok),
                Some(json!({ "CurrentPw": "secret", "NewPw": new_pw })),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    // The old password still works.
    let (st, _, _) = h.send(login_req("admin", "secret")).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn reset_returns_working_one_time_password() {
    let h = TestHarness::new("users_reset").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let (st, user) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&tok),
            Some(json!({ "Name": "bob", "Password": "old-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let bob = user["Id"].as_str().unwrap().to_string();

    let (st, body) = h
        .json_req(
            Method::POST,
            &format!("/Users/{bob}/Password"),
            Some(&tok),
            Some(json!({ "ResetPassword": true })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let otp = body["OneTimePassword"].as_str().unwrap().to_string();
    assert_eq!(otp.len(), 16);
    assert!(otp
        .chars()
        .all(|c| c.is_ascii_alphanumeric() && !"0O1lI".contains(c)));

    let (st, _, _) = h.send(login_req("bob", &otp)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = h.send(login_req("bob", "old-pw")).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn hidden_user_not_in_public_list() {
    let h = TestHarness::new("users_hidden").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let (_, user) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&tok),
            Some(json!({ "Name": "bob", "Password": "pw-bob" })),
        )
        .await;
    let bob = user["Id"].as_str().unwrap().to_string();

    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|u| u["Name"].as_str().unwrap().to_string())
            .collect()
    };
    let (_, list) = h.json_req(Method::GET, "/Users/Public", None, None).await;
    assert!(names(&list).contains(&"bob".to_string()));

    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{bob}/Policy"),
            Some(&tok),
            Some(json!({ "IsAdministrator": false, "IsDisabled": false, "IsHidden": true })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = h.json_req(Method::GET, "/Users/Public", None, None).await;
    assert!(!names(&list).contains(&"bob".to_string()));

    let (_, u) = h
        .json_req(Method::GET, &format!("/Users/{bob}"), Some(&tok), None)
        .await;
    assert_eq!(u["Policy"]["IsHidden"], json!(true));

    // A policy update that omits IsHidden keeps it.
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{bob}/Policy"),
            Some(&tok),
            Some(json!({ "IsAdministrator": false, "IsDisabled": false })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = h.json_req(Method::GET, "/Users/Public", None, None).await;
    assert!(!names(&list).contains(&"bob".to_string()));
}

#[tokio::test]
async fn legacy_empty_password_only_local() {
    let h = TestHarness::new("users_legacy_empty").await;
    h.state.db.create_user("legacy", "", false).await.unwrap();
    assert_eq!(h.state.db.count_users_without_password().await.unwrap(), 1);

    let (st, _, _) = h.send(login_req("legacy", "")).await;
    assert_eq!(st, StatusCode::OK);

    let remote: IpAddr = "192.168.1.50".parse().unwrap();
    let (st, _, _) = h.send_from(login_req("legacy", ""), remote).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let mut req = login_req("legacy", "");
    req.headers_mut()
        .insert("X-Forwarded-For", "192.168.1.50".parse().unwrap());
    let (st, _, _) = h.send(req).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unknown_and_passwordless_logins_cost_a_password_check() {
    let h = TestHarness::new("users_login_timing").await;
    h.complete_setup_and_login().await;
    h.state.db.create_user("legacy", "", false).await.unwrap();
    let admin = h.state.db.get_user_by_name("admin").await.unwrap().unwrap();
    // What a wrong password for a real account costs (best of two runs).
    let reference = (0..2)
        .map(|_| {
            let start = std::time::Instant::now();
            assert!(!jf_auth::verify_password("wrong", &admin.password_hash));
            start.elapsed()
        })
        .min()
        .unwrap();

    let remote: IpAddr = "192.0.2.80".parse().unwrap();
    for (user, pw) in [("nobody", "x"), ("legacy", ""), ("legacy", "x")] {
        let start = std::time::Instant::now();
        let (st, _, _) = h.send_from(login_req(user, pw), remote).await;
        let took = start.elapsed();
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{user}");
        // Generous margin: without a dummy check these answer in about 1% of the time.
        assert!(took >= reference / 3, "{user}/{pw:?}: {took:?} vs {reference:?}");
    }
}
