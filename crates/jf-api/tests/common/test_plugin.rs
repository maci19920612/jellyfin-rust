//! The test plugin (`jf-test-plugin`) installed into a harness, and a second user.

use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};

use super::TestHarness;

pub const ID: &str = "00000000-0000-4000-8000-000000000001";
pub const NID: &str = "00000000000040008000000000000001";

pub fn manifest() -> String {
    json!({
        "id": ID,
        "name": "Test plugin",
        "version": "1.0.0",
        "author": "Tests",
        "entry": "jf-test-plugin",
        "providerName": "Test provider",
        "capabilities": ["metadata", "images", "episodeList", "tasks"],
        "kinds": ["Series", "Season", "Episode", "Movie", "Person"],
        "providerIds": [{ "key": "Test", "name": "Test", "kinds": ["Series", "Episode"] }],
        "externalUrls": [{ "kind": "Series", "name": "Test site", "template": "https://test.example.invalid/series/{Test}" }],
        "displayOrders": [{ "id": "official", "name": "Aired" }, { "id": "dvd", "name": "DVD" }],
        "settings": [
            { "key": "mode", "label": "Mode", "type": "text", "default": "ok" },
            { "key": "apiKey", "label": "API key", "type": "secret" },
            { "key": "cacheHours", "label": "Cache hours", "type": "number", "min": 1, "default": 1 }
        ]
    })
    .to_string()
}

/// Installs the test plugin into `<data>/plugins/test` (or a bundled folder) and syncs it.
pub async fn install(h: &TestHarness, bundled: bool, settings: Value) -> std::path::PathBuf {
    let root = if bundled { h.tmp_dir.join("bundled") } else { h.tmp_dir.join("plugins") };
    let dir = root.join("test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest()).unwrap();
    std::fs::copy(jf_plugins::test_support::test_plugin_path(), dir.join("jf-test-plugin")).unwrap();
    let found = if bundled {
        jf_plugins::discover(Some(&root), &h.tmp_dir.join("plugins"))
    } else {
        jf_plugins::discover(None, &root)
    };
    jf_plugins::sync_registry(&h.state.db, &found).await.unwrap();
    h.state.db.set_plugin_config(ID, &settings.to_string()).await.unwrap();
    dir
}

pub async fn login_as_viewer(h: &TestHarness, admin: &str) -> String {
    let (st, _) = h
        .json_req(Method::POST, "/Users/New", Some(admin), Some(json!({"Name": "viewer", "Password": "pw1"})))
        .await;
    assert_eq!(st, StatusCode::OK);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            "X-Emby-Authorization",
            r#"MediaBrowser Client="TestClient", Device="TestDevice", DeviceId="dev-2", Version="1.0.0""#,
        )
        .body(Body::from(json!({"Username": "viewer", "Pw": "pw1"}).to_string()))
        .unwrap();
    let (st, _, bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    serde_json::from_slice::<Value>(&bytes).unwrap()["AccessToken"].as_str().unwrap().to_owned()
}
