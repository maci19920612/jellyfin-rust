//! The /Plugins API against the test plugin.

mod common;

use axum::body::Body;
use common::TestHarness;
use http::{header, Method, Request, StatusCode};
use jf_plugins::RuntimeStatus;
use serde_json::{json, Value};

const ID: &str = "00000000-0000-4000-8000-000000000001";
const NID: &str = "00000000000040008000000000000001";

fn manifest() -> String {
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
        "settings": [
            { "key": "mode", "label": "Mode", "type": "text", "default": "ok" },
            { "key": "apiKey", "label": "API key", "type": "secret" },
            { "key": "cacheHours", "label": "Cache hours", "type": "number", "min": 1, "default": 1 }
        ]
    })
    .to_string()
}

/// Installs the test plugin into `<data>/plugins/test` (or a bundled folder) and syncs it.
async fn install(h: &TestHarness, bundled: bool, settings: Value) -> std::path::PathBuf {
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

async fn login_as_viewer(h: &TestHarness, admin: &str) -> String {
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

#[tokio::test]
async fn plugins_list_shows_status_and_ready() {
    let h = TestHarness::new("plugins_list").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    h.state.plugins.start(ID).await.unwrap();
    let (st, list) = h.json_req(Method::GET, "/Plugins", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let p = &list[0];
    assert_eq!(p["Name"], "Test plugin");
    assert_eq!(p["Id"], NID);
    assert_eq!(p["Status"], "Active");
    assert_eq!(p["Ready"], true);
    assert_eq!(p["CanUninstall"], true);
    assert_eq!(p["HasImage"], false);
    assert_eq!(p["Source"], "user");
    assert_eq!(p["Author"], "Tests");
    assert!(p["ConfigurationFileName"].is_null());
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn non_admins_see_plugins_without_details() {
    let h = TestHarness::new("plugins_list_viewer").await;
    let (admin, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    let viewer = login_as_viewer(&h, &admin).await;
    let (st, list) = h.json_req(Method::GET, "/Plugins", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list[0]["Name"], "Test plugin");
    assert!(list[0].get("StderrTail").is_none());
    assert!(list[0].get("Source").is_none());
}

#[tokio::test]
async fn enable_disable_starts_and_stops() {
    let h = TestHarness::new("plugins_toggle").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    h.state.plugins.start(ID).await.unwrap();

    let (st, _) = h.json_req(Method::POST, &format!("/Plugins/{NID}/1.0.0/Disable"), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(matches!(h.state.plugins.runtime_status(ID).await, RuntimeStatus::Stopped));
    assert_eq!(h.state.db.get_plugin(ID).await.unwrap().unwrap().status, "Disabled");
    let (_, list) = h.json_req(Method::GET, "/Plugins", Some(&token), None).await;
    assert_eq!(list[0]["Status"], "Disabled");

    let (st, _) = h.json_req(Method::POST, &format!("/Plugins/{NID}/1.0.0/Enable"), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(matches!(h.state.plugins.runtime_status(ID).await, RuntimeStatus::Running { .. }));
    assert_eq!(h.state.db.get_plugin(ID).await.unwrap().unwrap().status, "Active");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn get_configuration_never_returns_secrets() {
    let h = TestHarness::new("plugins_secrets").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    let url = format!("/Plugins/{NID}/Configuration");
    let (st, _) = h.json_req(Method::POST, &url, Some(&token), Some(json!({"mode": "ok", "apiKey": "k1"}))).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, cfg) = h.json_req(Method::GET, &url, Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cfg["apiKey"].is_null(), "{cfg}");
    assert_eq!(cfg["apiKey__set"], true);
    assert_eq!(cfg["mode"], "ok");
    assert_eq!(cfg["cacheHours"], 1, "defaults are filled in");
    let stored = h.state.db.get_plugin(ID).await.unwrap().unwrap().config_json;
    assert_eq!(serde_json::from_str::<Value>(&stored).unwrap()["apiKey"], "k1");

    // Saving the form again without touching the key keeps it.
    let (st, _) = h.json_req(Method::POST, &url, Some(&token), Some(json!({"mode": "ok", "apiKey": null, "apiKey__set": true, "cacheHours": 3}))).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let stored = h.state.db.get_plugin(ID).await.unwrap().unwrap().config_json;
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["apiKey"], "k1");
    assert_eq!(stored["cacheHours"], 3);
}

#[tokio::test]
async fn invalid_settings_are_400_with_field_errors() {
    let h = TestHarness::new("plugins_invalid").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    let (st, body) = h
        .json_req(Method::POST, &format!("/Plugins/{NID}/Configuration"), Some(&token), Some(json!({"cacheHours": 0})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body["Errors"]["cacheHours"].is_string(), "{body}");
}

#[tokio::test]
async fn settings_the_plugin_rejects_are_400() {
    let h = TestHarness::new("plugins_rejected").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({"mode": "reject-config"})).await;
    h.state.plugins.start(ID).await.unwrap();
    let (st, body) = h
        .json_req(Method::POST, &format!("/Plugins/{NID}/Configuration"), Some(&token), Some(json!({"mode": "reject-config", "apiKey": "bad"})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body["Errors"]["apiKey"].is_string(), "{body}");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn uninstall_user_plugin_removes_folder_and_data() {
    let h = TestHarness::new("plugins_uninstall").await;
    let (token, _) = h.complete_setup_and_login().await;
    let dir = install(&h, false, json!({})).await;
    h.state.plugins.start(ID).await.unwrap();
    let data = h.tmp_dir.join("plugin-data").join(NID);
    assert!(data.is_dir());
    let (st, _) = h.json_req(Method::DELETE, &format!("/Plugins/{NID}"), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!dir.exists());
    assert!(!data.exists());
    assert!(h.state.db.get_plugin(ID).await.unwrap().is_none());
    assert!(matches!(h.state.plugins.runtime_status(ID).await, RuntimeStatus::Stopped));
}

#[tokio::test]
async fn bundled_plugin_cannot_be_uninstalled() {
    let h = TestHarness::new("plugins_bundled").await;
    let (token, _) = h.complete_setup_and_login().await;
    let dir = install(&h, true, json!({})).await;
    let (st, _) = h.json_req(Method::DELETE, &format!("/Plugins/{NID}/1.0.0"), Some(&token), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(dir.exists());
    let (_, list) = h.json_req(Method::GET, "/Plugins", Some(&token), None).await;
    assert_eq!(list[0]["CanUninstall"], false);
}

#[tokio::test]
async fn non_admin_cannot_configure_or_toggle() {
    let h = TestHarness::new("plugins_viewer").await;
    let (admin, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    let viewer = login_as_viewer(&h, &admin).await;
    for (method, url) in [
        (Method::GET, format!("/Plugins/{NID}/Configuration")),
        (Method::POST, format!("/Plugins/{NID}/Configuration")),
        (Method::POST, format!("/Plugins/{NID}/1.0.0/Disable")),
        (Method::DELETE, format!("/Plugins/{NID}")),
        (Method::GET, format!("/Plugins/{NID}/Manifest")),
    ] {
        let (st, _) = h.json_req(method.clone(), &url, Some(&viewer), Some(json!({}))).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {url}");
    }
}

#[tokio::test]
async fn manifest_and_image_are_served() {
    let h = TestHarness::new("plugins_image").await;
    let (token, _) = h.complete_setup_and_login().await;
    let dir = install(&h, false, json!({})).await;
    let mut m: Value = serde_json::from_str(&manifest()).unwrap();
    m["image"] = json!("logo.png");
    std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
    std::fs::write(dir.join("logo.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    let found = jf_plugins::discover(None, &h.tmp_dir.join("plugins"));
    jf_plugins::sync_registry(&h.state.db, &found).await.unwrap();

    let (st, manifest) = h.json_req(Method::GET, &format!("/Plugins/{NID}/Manifest"), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(manifest["providerName"], "Test provider");
    let (_, list) = h.json_req(Method::GET, "/Plugins", Some(&token), None).await;
    assert_eq!(list[0]["HasImage"], true);
    let req = Request::builder()
        .uri(format!("/Plugins/{NID}/Image"))
        .header("X-Emby-Token", &token)
        .body(Body::empty())
        .unwrap();
    let (st, headers, bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert!(bytes.starts_with(b"\x89PNG"));
}
