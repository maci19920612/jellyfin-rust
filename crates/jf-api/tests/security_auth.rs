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

/// Creates an API key through the API and returns the full key from the response.
async fn create_api_key(h: &TestHarness, admin: &str, app: &str) -> String {
    let uri = format!("/Auth/Keys?app={app}");
    let (st, body) = h.json_req(Method::POST, &uri, Some(admin), None).await;
    assert_eq!(st, StatusCode::OK);
    body["AccessToken"].as_str().expect("full key in response").to_string()
}

async fn key_status(h: &TestHarness, key: &str) -> StatusCode {
    let uri = format!("/System/Info?api_key={key}");
    h.json_req(Method::GET, &uri, None, None).await.0
}

#[tokio::test]
async fn delete_by_id_and_key() {
    let h = TestHarness::new("apikey_delete").await;
    let (admin, _) = h.complete_setup_and_login().await;
    let key_one = create_api_key(&h, &admin, "One").await;
    let key_two = create_api_key(&h, &admin, "Two").await;
    assert_eq!(key_status(&h, &key_one).await, StatusCode::OK);
    assert_eq!(key_status(&h, &key_two).await, StatusCode::OK);

    // The list shows each key masked, with the row id, and never a full key.
    let (st, list) = h.json_req(Method::GET, "/Auth/Keys", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    let raw = list.to_string();
    assert!(!raw.contains(&key_one) && !raw.contains(&key_two), "full key listed: {raw}");
    let items = list["Items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let one = items.iter().find(|i| i["AppName"] == "One").unwrap();
    assert_eq!(one["AccessToken"], format!("{}…", &key_one[..4]));
    // Upstream's AuthenticationInfo.Id is an int64, so Id is a JSON number.
    assert!(one["Id"].is_i64(), "Id must be a JSON number: {one}");
    let id_one = one["Id"].as_i64().unwrap();

    // Revoke by row id.
    let uri = format!("/Auth/Keys/{id_one}");
    let (st, _) = h.json_req(Method::DELETE, &uri, Some(&admin), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(key_status(&h, &key_one).await, StatusCode::UNAUTHORIZED);
    assert_eq!(key_status(&h, &key_two).await, StatusCode::OK);

    // Revoke by the full key.
    let uri = format!("/Auth/Keys/{key_two}");
    let (st, _) = h.json_req(Method::DELETE, &uri, Some(&admin), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(key_status(&h, &key_two).await, StatusCode::UNAUTHORIZED);

    let (_, list) = h.json_req(Method::GET, "/Auth/Keys", Some(&admin), None).await;
    assert_eq!(list["TotalRecordCount"], 0);
}

/// `DELETE /Auth/Keys/{value}` with the value percent-encoded (masked values end in `…`).
fn revoke_uri(value: &str) -> String {
    format!("/Auth/Keys/{}", value.replace('…', "%E2%80%A6"))
}

async fn listed_key_count(h: &TestHarness, admin: &str) -> serde_json::Value {
    let (_, list) = h.json_req(Method::GET, "/Auth/Keys", Some(admin), None).await;
    list["TotalRecordCount"].clone()
}

#[tokio::test]
async fn delete_by_listed_masked_value() {
    let h = TestHarness::new("apikey_delete_masked").await;
    let (admin, _) = h.complete_setup_and_login().await;
    let key = create_api_key(&h, &admin, "Listed").await;

    // Upstream clients revoke with the AccessToken that GET /Auth/Keys lists: the masked value.
    let (_, list) = h.json_req(Method::GET, "/Auth/Keys", Some(&admin), None).await;
    let listed = list["Items"][0]["AccessToken"].as_str().unwrap().to_string();
    let uri = revoke_uri(&listed);
    let (st, _) = h.json_req(Method::DELETE, &uri, Some(&admin), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(key_status(&h, &key).await, StatusCode::UNAUTHORIZED);
    assert_eq!(listed_key_count(&h, &admin).await, 0);

    // Two keys listed with the same value: ambiguous, so neither is deleted.
    for (app, hash) in [("A", "hash_a"), ("B", "hash_b")] {
        h.state.db.create_api_key(app, hash, "abcd…").await.unwrap();
    }
    let (st, body) = h
        .json_req(Method::DELETE, &revoke_uri("abcd…"), Some(&admin), None)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("by Id"), "{body}");
    assert_eq!(listed_key_count(&h, &admin).await, 2);

    // A value that matches nothing keeps upstream's 204.
    let (st, _) = h
        .json_req(Method::DELETE, &revoke_uri("ffff…"), Some(&admin), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(listed_key_count(&h, &admin).await, 2);

    // An integer that is no row id is still tried as a listed value.
    h.state.db.create_api_key("C", "hash_c", "4242").await.unwrap();
    let (st, _) = h.json_req(Method::DELETE, "/Auth/Keys/4242", Some(&admin), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(listed_key_count(&h, &admin).await, 2);
}

#[tokio::test]
async fn plaintext_api_keys_are_hashed_on_startup() {
    let h = TestHarness::new("apikey_hash").await;
    h.complete_setup_and_login().await;
    // A key stored in plain text by an earlier version (as the migration leaves it).
    let legacy = "1e9ac7f0d2b34c5a8e6f7a0b1c2d3e4f5a6b7c8d9e0f1a2b";
    let pool = h.state.db.pool();
    sqlx::query(
        "INSERT INTO api_keys (access_token, token_hash, app_name, date_created)
         VALUES (?, NULL, 'Legacy', '2026-01-01T00:00:00Z')",
    )
    .bind(legacy)
    .execute(pool)
    .await
    .unwrap();

    // Keys are only ever looked up by hash, so the legacy key works once it is hashed.
    assert_eq!(key_status(&h, legacy).await, StatusCode::UNAUTHORIZED);
    assert_eq!(jf_auth::ensure_api_keys_hashed(&h.state.db).await.unwrap(), 1);
    assert_eq!(jf_auth::ensure_api_keys_hashed(&h.state.db).await.unwrap(), 0);
    assert_eq!(key_status(&h, legacy).await, StatusCode::OK);

    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT access_token, token_hash FROM api_keys")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(rows, vec![("1e9a…".to_string(), Some(jf_auth::hash_token(legacy)))]);
}

#[tokio::test]
async fn upgrade_leaves_no_plaintext_api_key_in_db_file() {
    let dir = std::env::temp_dir().join(format!("jf_apikey_upgrade_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("jellyfin.db");
    let legacy = "5b0d3e9f7a1c4e6b8d2f0a3c5e7b9d1f3a5c7e9b0d2f4a6c";

    // A database as the previous version left it: plain-text key, hashing migration not run.
    // One connection: another pooled one may keep the old schema and reject the INSERT.
    let db = jf_db::connect(&path).await.unwrap();
    let mut conn = db.pool().acquire().await.unwrap();
    for sql in [
        "DELETE FROM _sqlx_migrations WHERE version = 20261207000003",
        "DROP TABLE api_keys",
        "CREATE TABLE api_keys (access_token TEXT PRIMARY KEY NOT NULL,
             app_name TEXT NOT NULL, date_created TEXT NOT NULL)",
    ] {
        sqlx::query(sql).execute(&mut *conn).await.unwrap();
    }
    sqlx::query("INSERT INTO api_keys VALUES (?, 'Old', '2026-01-01T00:00:00Z')")
        .bind(legacy)
        .execute(&mut *conn)
        .await
        .unwrap();
    // On a long-running install the old pages have long been written to the main file.
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    db.pool().close().await;
    let file_has_key = |path: &std::path::Path| {
        let bytes = std::fs::read(path).unwrap_or_default();
        bytes.windows(legacy.len()).any(|w| w == legacy.as_bytes())
    };
    assert!(file_has_key(&path), "fixture must hold the key in the file");

    // Startup as in jf-server: migrations, hashing, then compaction since keys were hashed.
    let db = jf_db::connect(&path).await.unwrap();
    assert_eq!(jf_auth::ensure_api_keys_hashed(&db).await.unwrap(), 1);
    // The migration numbered the copied row.
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM api_keys")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert_eq!(ids, vec![1]);
    db.vacuum().await.unwrap();
    db.pool().close().await;

    let wal = dir.join("jellyfin.db-wal");
    let leaked = file_has_key(&path) || file_has_key(&wal);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!leaked, "plain-text key left in the database file");
}
