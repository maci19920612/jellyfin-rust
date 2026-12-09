//! Refreshing items through the library's providers, with the test plugin as a provider.
//! Every library here disables TheMovieDb and TVMaze, so nothing reaches the network.

mod common;

use common::test_plugin::{install, ID};
use common::TestHarness;
use http::{Method, StatusCode};
use jf_db::{ItemQuery, ItemRow, LibraryRow};
use serde_json::{json, Value};

const OFFLINE: [&str; 2] = ["TheMovieDb", "TVMaze"];

/// A TV library with `Show (2001)/Season 01/Show - S01E01.mkv`, scanned, with the test plugin
/// running (plugin settings `settings`) and `disabled` providers off.
async fn tv_library(h: &TestHarness, settings: Value, disabled: &[&str]) -> LibraryRow {
    install(h, false, settings).await;
    h.state.plugins.start(ID).await.unwrap();
    let season = h.tmp_dir.join("media").join("Show (2001)").join("Season 01");
    std::fs::create_dir_all(&season).unwrap();
    std::fs::write(season.join("Show - S01E01.mkv"), b"not really a video").unwrap();
    let root = h.tmp_dir.join("media").to_string_lossy().to_string();
    let lib = h.state.db.create_library("Shows", "tvshows", &[root]).await.unwrap();
    let options = json!({ "DisabledMetadataFetchers": disabled, "DisabledImageFetchers": disabled });
    h.state.db.set_library_options(&lib.id, &options.to_string()).await.unwrap();
    jf_library::scan_library(&h.state.db, &lib).await.unwrap();
    h.state.db.get_library(&lib.id).await.unwrap().unwrap()
}

async fn item_of(h: &TestHarness, kind: &str) -> ItemRow {
    let (items, _) = h
        .state
        .db
        .query_items(&ItemQuery { include_item_types: vec![kind.to_string()], ..Default::default() })
        .await
        .unwrap();
    assert_eq!(items.len(), 1, "one {kind}");
    items.into_iter().next().unwrap()
}

async fn refresh(h: &TestHarness, token: &str, id: &str) {
    let (st, _) = h.json_req(Method::POST, &format!("/Items/{id}/Refresh"), Some(token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn plugin_metadata_fills_series_and_episode() {
    let h = TestHarness::new("refresh_plugin").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "imageUrl": "http://127.0.0.1/x.jpg" }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let episode = item_of(&h, "Episode").await;
    refresh(&h, &token, &series.id).await;
    refresh(&h, &token, &episode.id).await;

    let series = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_eq!(series.overview.as_deref(), Some("From the test plugin"));
    assert_eq!(series.provider_ids().get("Test").map(String::as_str), Some("42"));
    assert_eq!(series.genres(), ["Testing"]);
    let episode = h.state.db.get_item_by_id(&episode.id).await.unwrap().unwrap();
    assert!(episode.name.ends_with("(test)"), "episode name from the plugin: {}", episode.name);
    assert_eq!(episode.overview.as_deref(), Some("From the test plugin"));
    assert_eq!(episode.provider_ids().get("Test").map(String::as_str), Some("42"));
    assert_eq!(episode.index_number, Some(1), "numbers stay those of the file");

    // The series page links to the plugin's site, from the id the plugin supplied.
    let (st, dto) = h.json_req(Method::GET, &format!("/Items/{}", series.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dto["ExternalUrls"], json!([{ "Name": "Test site", "Url": "https://test.example.invalid/series/42" }]));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn disabled_plugin_source_is_skipped() {
    let h = TestHarness::new("refresh_disabled").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &["Test provider", "TheMovieDb", "TVMaze"]).await;
    let series = item_of(&h, "Series").await;
    refresh(&h, &token, &series.id).await;
    let series = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_eq!(series.overview, None);
    assert!(!series.provider_ids().contains_key("Test"));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn plugin_image_on_private_address_is_skipped() {
    let h = TestHarness::new("refresh_private_image").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "imageUrl": "http://127.0.0.1:9/poster.jpg" }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    refresh(&h, &token, &series.id).await;
    let images = h.state.db.get_item_images(&series.id).await.unwrap();
    assert!(images.iter().all(|i| i.image_type != "Primary"), "{images:?}");
    // The metadata still arrived.
    let series = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_eq!(series.overview.as_deref(), Some("From the test plugin"));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn a_failing_provider_does_not_stop_the_refresh() {
    let h = TestHarness::new("refresh_failing").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "mode": "crash-after-first" }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let episode = item_of(&h, "Episode").await;
    refresh(&h, &token, &series.id).await;
    // The plugin exits on its second metadata.get: the refresh still succeeds.
    refresh(&h, &token, &episode.id).await;
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn display_order_round_trips_and_triggers_refresh() {
    let h = TestHarness::new("refresh_display_order").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let episode = item_of(&h, "Episode").await;
    refresh(&h, &token, &episode.id).await;
    let before = h.state.db.get_item_by_id(&episode.id).await.unwrap().unwrap();
    assert_eq!(before.tags(), ["order:default"]);

    let (st, _) = h
        .json_req(Method::POST, &format!("/Items/{}", series.id), Some(&token), Some(json!({ "DisplayOrder": "dvd" })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, dto) = h.json_req(Method::GET, &format!("/Items/{}", series.id), Some(&token), None).await;
    assert_eq!(dto["DisplayOrder"], "dvd");

    // The series' episodes are refreshed in the background with the new order.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let e = h.state.db.get_item_by_id(&episode.id).await.unwrap().unwrap();
        if e.tags() == ["order:dvd"] {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "episode not refreshed: {:?}", e.tags());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // Back to the provider's default.
    let (st, _) = h
        .json_req(Method::POST, &format!("/Items/{}", series.id), Some(&token), Some(json!({ "DisplayOrder": "" })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap().display_order, None);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn metadata_editor_lists_plugin_ids_and_orders() {
    let h = TestHarness::new("metadata_editor").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let (st, info) = h.json_req(Method::GET, &format!("/Items/{}/MetadataEditor", series.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let keys: Vec<(&str, &str)> = info["ExternalIdInfos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["Key"].as_str().unwrap(), i["Name"].as_str().unwrap()))
        .collect();
    assert_eq!(keys, [("Imdb", "IMDb"), ("Tmdb", "TheMovieDb"), ("TvMaze", "TVMaze"), ("Test", "Test")]);
    assert_eq!(info["ExternalIdInfos"][3]["Type"], "Series");
    assert_eq!(
        info["DisplayOrders"],
        json!([
            { "Id": "official", "Name": "Aired", "Provider": "Test provider" },
            { "Id": "dvd", "Name": "DVD", "Provider": "Test provider" }
        ])
    );
    // Episodes have no episode order to pick, and the test plugin's id applies to them too.
    let episode = item_of(&h, "Episode").await;
    let (_, info) = h.json_req(Method::GET, &format!("/Items/{}/MetadataEditor", episode.id), Some(&token), None).await;
    assert_eq!(info["DisplayOrders"], json!([]));
    assert!(info["ExternalIdInfos"].as_array().unwrap().iter().any(|i| i["Key"] == "Test"));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn provider_ids_can_be_edited() {
    let h = TestHarness::new("provider_ids_edit").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let url = format!("/Items/{}", series.id);
    let (st, _) = h
        .json_req(Method::POST, &url, Some(&token), Some(json!({ "ProviderIds": { "Tvdb": " 1001 ", "Imdb": "tt0000001" } })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let ids = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap().provider_ids();
    assert_eq!(ids.get("Tvdb").map(String::as_str), Some("1001"));
    assert_eq!(ids.get("Imdb").map(String::as_str), Some("tt0000001"));
    // An empty value removes the id.
    let (st, _) = h
        .json_req(Method::POST, &url, Some(&token), Some(json!({ "ProviderIds": { "Tvdb": "1001", "Imdb": "" } })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let ids = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap().provider_ids();
    assert!(!ids.contains_key("Imdb"));
    let (st, _) = h
        .json_req(Method::POST, &url, Some(&token), Some(json!({ "ProviderIds": { "bad key": "1" } })))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    h.state.plugins.shutdown_all().await;
}
