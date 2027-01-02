//! Identify: searching every provider for an item, and applying the chosen match.
//! Libraries disable TheMovieDb and TVMaze, so nothing reaches the network.

use crate::common::test_plugin::{item_of, login_as_viewer, manifest, tv_library, OFFLINE};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use serde_json::{json, Value};

const FAILING_ID: &str = "00000000-0000-4000-8000-000000000002";

/// A second copy of the test plugin, "Failing provider", whose searches fail.
async fn install_failing(h: &TestHarness) {
    let root = h.tmp_dir.join("plugins");
    let dir = root.join("failing");
    std::fs::create_dir_all(&dir).unwrap();
    let mut m: Value = serde_json::from_str(&manifest()).unwrap();
    m["id"] = json!(FAILING_ID);
    m["name"] = json!("Failing plugin");
    m["providerName"] = json!("Failing provider");
    std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
    std::fs::copy(jf_plugins::test_support::test_plugin_path(), dir.join("jf-test-plugin")).unwrap();
    let found = jf_plugins::discover(None, &root);
    jf_plugins::sync_registry(&h.state.db, &found).await.unwrap();
    h.state.db.set_plugin_config(FAILING_ID, &json!({ "mode": "fail-search" }).to_string()).await.unwrap();
    h.state.plugins.start(FAILING_ID).await.unwrap();
}

#[tokio::test]
async fn remote_search_merges_builtin_and_plugin_results() {
    let h = TestHarness::new("identify_search").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let body = json!({ "SearchInfo": { "Name": "Show", "Year": 2001 }, "ItemId": series.id });
    let (st, results) = h.json_req(Method::POST, "/Items/RemoteSearch/Series", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        results,
        json!([{
            "Name": "Show (test)",
            "ProductionYear": 2001,
            "ProviderIds": { "Test": "42" },
            "SearchProviderName": "Test provider"
        }])
    );
    // Asking one provider by name.
    let only = json!({ "SearchInfo": { "Name": "Show" }, "ItemId": series.id, "SearchProviderName": "TheMovieDb" });
    let (st, results) = h.json_req(Method::POST, "/Items/RemoteSearch/Series", Some(&token), Some(only)).await;
    assert_eq!((st, results), (StatusCode::OK, json!([])));
    // People and collections can be searched too.
    let person = json!({ "SearchInfo": { "Name": "Ada" }, "ItemId": series.id });
    let (st, results) = h.json_req(Method::POST, "/Items/RemoteSearch/Person", Some(&token), Some(person)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(results[0]["Name"], "Ada (test)");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn one_failing_provider_does_not_fail_search() {
    let h = TestHarness::new("identify_failing").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    install_failing(&h).await;
    let series = item_of(&h, "Series").await;
    let body = json!({ "SearchInfo": { "Name": "Show" }, "ItemId": series.id });
    let (st, results) = h.json_req(Method::POST, "/Items/RemoteSearch/Series", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::OK);
    let names: Vec<&str> = results.as_array().unwrap().iter().map(|r| r["SearchProviderName"].as_str().unwrap()).collect();
    assert_eq!(names, ["Test provider"]);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn apply_sets_ids_and_refreshes() {
    let h = TestHarness::new("identify_apply").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let mut before = series.clone();
    before.set_provider_ids(&[("Imdb".to_owned(), "tt9999999".to_owned())].into());
    h.state.db.upsert_item(&before).await.unwrap();

    let chosen = json!({ "Name": "Show (test)", "ProviderIds": { "Test": "77" }, "SearchProviderName": "Test provider" });
    let (st, _) = h
        .json_req(Method::POST, &format!("/Items/RemoteSearch/Apply/{}?ReplaceAllImages=false", series.id), Some(&token), Some(chosen))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let after = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    let ids = after.provider_ids();
    assert_eq!(ids.get("Test").map(String::as_str), Some("77"), "the chosen id wins over the provider's");
    assert!(!ids.contains_key("Imdb"), "the old ids are replaced");
    assert_eq!(after.name, "Show (test)", "refreshed with full refresh");
    assert_eq!(after.overview.as_deref(), Some("From the test plugin"));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn apply_is_admin_only() {
    let h = TestHarness::new("identify_admin").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let viewer = login_as_viewer(&h, &token).await;
    let chosen = json!({ "Name": "x", "ProviderIds": { "Test": "77" } });
    let (st, _) = h.json_req(Method::POST, &format!("/Items/RemoteSearch/Apply/{}", series.id), Some(&viewer), Some(chosen)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let bad = json!({ "Name": "x", "ProviderIds": { "not a key": "1" } });
    let (st, _) = h.json_req(Method::POST, &format!("/Items/RemoteSearch/Apply/{}", series.id), Some(&token), Some(bad)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn search_is_admin_only() {
    let h = TestHarness::new("identify_search_admin").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let viewer = login_as_viewer(&h, &token).await;
    let body = json!({ "SearchInfo": { "Name": "Show" }, "ItemId": series.id });
    // Searching spends the admin's provider keys and leads only to Apply, which is admin-only.
    let (st, _) = h.json_req(Method::POST, "/Items/RemoteSearch/Series", Some(&viewer), Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.json_req(Method::POST, "/Items/RemoteSearch/Series", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::OK);
    h.state.plugins.shutdown_all().await;
}
