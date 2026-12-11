//! The TheTVDB client and cache against the fake TheTVDB.

mod support;

use std::time::Duration;

use jellyfin_rust_plugin_tvdb::cache::Cache;
use jellyfin_rust_plugin_tvdb::client::{TvdbClient, TvdbError};
use jellyfin_rust_plugin_tvdb::plugin::TvdbPlugin;
use jellyfin_rust_plugin_tvdb::tvdb::Tvdb;
use jf_plugin_sdk::client::ClientError;
use jf_plugin_sdk::testing::harness;
use jf_plugin_sdk::*;
use serde_json::json;
use support::{fake_tvdb, FakeTvdb, API_KEY};

fn client(fake: &FakeTvdb, key: &str) -> TvdbClient {
    TvdbClient::new(fake.base_url(), key.into(), Some("1234".into()), reqwest::Client::new())
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    // The clock can repeat between parallel tests, so a counter keeps names apart.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-tvdb-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn logs_in_with_key_and_pin() {
    let fake = fake_tvdb().await;
    let c = client(&fake, API_KEY);
    let found = c.search("Synthetic Show", "series", 5).await.unwrap();
    assert_eq!(found[0].tvdb_id, "1001");
    assert_eq!(found[0].name, "Synthetic Show");
    let reqs = fake.requests();
    assert_eq!(reqs[0].path, "/login");
    assert_eq!(reqs[0].body.as_ref().unwrap(), &json!({ "apikey": API_KEY, "pin": "1234" }));
    assert_eq!(reqs[1].path, "/search");
    assert_eq!(reqs[1].auth.as_deref(), Some("Bearer token-1"));
    assert_eq!(reqs[1].query.get("type").map(String::as_str), Some("series"));
    assert_eq!(reqs[1].query.get("limit").map(String::as_str), Some("5"));
    // The token is reused.
    c.search("Synthetic Movie", "movie", 5).await.unwrap();
    assert_eq!(fake.count("/login"), 1);
}

#[tokio::test]
async fn relogs_once_on_401() {
    let fake = fake_tvdb().await;
    let c = client(&fake, API_KEY);
    c.search("Synthetic Show", "series", 5).await.unwrap();
    fake.expire_token();
    let found = c.search("Synthetic Show", "series", 5).await.unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(fake.count("/login"), 2);
}

#[tokio::test]
async fn a_rejected_key_is_reported_without_retrying() {
    let fake = fake_tvdb().await;
    let c = client(&fake, "wrong-key");
    let err = c.search("Synthetic Show", "series", 5).await.unwrap_err();
    assert!(matches!(err, TvdbError::InvalidKey), "{err:?}");
    assert_eq!(fake.count("/login"), 1);
    assert_eq!(fake.count("/search"), 0);
}

#[tokio::test]
async fn retries_once_after_429() {
    let fake = fake_tvdb().await;
    let c = client(&fake, API_KEY);
    fake.fail_next(429);
    let found = c.search("Synthetic Movie", "movie", 5).await.unwrap();
    assert_eq!(found[0].tvdb_id, "2001");
    assert_eq!(fake.count("/search"), 2);

    fake.fail_next(429);
    fake.fail_next(429);
    let err = c.search("Synthetic Movie", "movie", 5).await.unwrap_err();
    assert!(matches!(err, TvdbError::RateLimited { .. }), "{err:?}");
}

#[tokio::test]
async fn missing_key_reports_not_configured() {
    let h = harness(TvdbPlugin::default());
    let dir = temp_dir("nokey");
    let init: InitializeResult = h
        .client
        .request(methods::INITIALIZE, json!({ "protocolVersion": 1, "settings": {}, "dataDir": dir }), None)
        .await
        .unwrap();
    assert!(!init.ready);
    assert!(init.message.unwrap().contains("API key"));
    let err = h
        .client
        .request::<GetResult>(methods::METADATA_GET, json!({ "kind": "Series", "lookup": { "name": "Synthetic Show" } }), None)
        .await
        .unwrap_err();
    let ClientError::Rpc(e) = err else { panic!("{err:?}") };
    assert_eq!(e.code, error_codes::NOT_CONFIGURED);
}

#[tokio::test]
async fn configure_rejects_a_key_tvdb_refuses() {
    let fake = fake_tvdb().await;
    let h = harness(TvdbPlugin::default());
    let settings = json!({ "apiKey": "wrong-key", "apiBaseUrl": fake.base_url() });
    let err = h.client.request::<serde_json::Value>(methods::CONFIGURE, json!({ "settings": settings }), None).await.unwrap_err();
    let ClientError::Rpc(e) = err else { panic!("{err:?}") };
    assert_eq!(e.code, error_codes::INVALID_PARAMS);
    assert!(e.data.unwrap()["fields"]["apiKey"].is_string());
    let ok = json!({ "apiKey": API_KEY, "apiBaseUrl": fake.base_url() });
    h.client.request::<serde_json::Value>(methods::CONFIGURE, json!({ "settings": ok }), None).await.unwrap();
}

#[tokio::test]
async fn cache_avoids_second_request() {
    let fake = fake_tvdb().await;
    let dir = temp_dir("cache");
    let tvdb = Tvdb::new(client(&fake, API_KEY), Cache::new(dir.clone()), Duration::from_secs(3600), Duration::from_secs(86400));
    let a = tvdb.search("Synthetic Show", "series").await.unwrap();
    let b = tvdb.search("Synthetic Show", "series").await.unwrap();
    assert_eq!(a.len(), b.len());
    assert_eq!(fake.count("/search"), 1);
    // A new process (new memory) still finds it on disk.
    let again = Tvdb::new(client(&fake, API_KEY), Cache::new(dir.clone()), Duration::from_secs(3600), Duration::from_secs(86400));
    again.search("Synthetic Show", "series").await.unwrap();
    assert_eq!(fake.count("/search"), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn purge_clears_disk_and_memory() {
    let fake = fake_tvdb().await;
    let dir = temp_dir("purge");
    let tvdb = Tvdb::new(client(&fake, API_KEY), Cache::new(dir.clone()), Duration::from_secs(3600), Duration::from_secs(86400));
    tvdb.search("Synthetic Show", "series").await.unwrap();
    assert!(std::fs::read_dir(dir.join("cache")).unwrap().count() > 0);
    tvdb.cache.purge().await;
    assert_eq!(std::fs::read_dir(dir.join("cache")).map(|d| d.count()).unwrap_or(0), 0);
    tvdb.search("Synthetic Show", "series").await.unwrap();
    assert_eq!(fake.count("/search"), 2);
    let _ = std::fs::remove_dir_all(dir);
}
