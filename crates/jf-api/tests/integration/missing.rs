//! Missing-episode placeholders: virtual seasons and episodes from a plugin's episode list.
//! The library disables TheMovieDb and TVMaze, so nothing reaches the network.

use crate::common::test_plugin::{item_of, login_as_viewer, refresh, tv_library, OFFLINE};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use jf_api::missing::reconcile_missing;
use jf_db::{ItemQuery, ItemRow, VirtualItems};
use jf_plugin_sdk::{EpisodeInfo, EpisodeListResult};
use serde_json::{json, Value};

fn ep(season: i32, episode: i32) -> EpisodeInfo {
    EpisodeInfo {
        season_number: season,
        episode_number: episode,
        name: Some(format!("Listed {season}x{episode}")),
        premiere_date: Some(format!("2001-0{season}-1{episode}")),
        overview: Some("From the list".into()),
        provider_ids: [("Test".to_owned(), format!("{season}{episode}"))].into(),
        ..Default::default()
    }
}

fn list(episodes: Vec<EpisodeInfo>) -> EpisodeListResult {
    let mut seasons: Vec<i32> = episodes.iter().map(|e| e.season_number).collect();
    seasons.dedup();
    EpisodeListResult { seasons, episodes, remove_all_missing: false }
}

/// Every season and episode of the library, virtual ones included: (type, season, episode, virtual).
async fn children(h: &TestHarness) -> Vec<(String, i32, i32, bool)> {
    let (rows, _) = h
        .state
        .db
        .query_items(&ItemQuery {
            include_item_types: vec!["Season".into(), "Episode".into()],
            virtual_items: VirtualItems::Show,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut out: Vec<(String, i32, i32, bool)> = rows
        .iter()
        .map(|r| {
            let (season, episode) = match r.item_type.as_str() {
                "Season" => (r.index_number.unwrap_or(-1), 0),
                _ => (r.parent_index_number.unwrap_or(-1), r.index_number.unwrap_or(-1)),
            };
            (r.item_type.clone(), season, episode, r.is_virtual)
        })
        .collect();
    out.sort();
    out
}

fn row(t: &str, season: i32, episode: i32, is_virtual: bool) -> (String, i32, i32, bool) {
    (t.to_owned(), season, episode, is_virtual)
}

async fn setup(name: &str) -> (TestHarness, String, String, ItemRow) {
    let h = TestHarness::new(name).await;
    let (token, user_id) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    (h, token, user_id, series)
}

#[tokio::test]
async fn reconcile_adds_missing_and_removes_stale() {
    let (h, _, _, series) = setup("missing_reconcile").await;
    let summary = reconcile_missing(&h.state, &series, &list(vec![ep(1, 1), ep(1, 2), ep(2, 1)])).await.unwrap();
    assert_eq!((summary.added, summary.removed), (3, 0), "S01E02, Season 2 and S02E01");
    assert_eq!(
        children(&h).await,
        [
            row("Episode", 1, 1, false),
            row("Episode", 1, 2, true),
            row("Episode", 2, 1, true),
            row("Season", 1, 0, false),
            row("Season", 2, 0, true),
        ]
    );
    let (rows, _) = h
        .state
        .db
        .query_items(&ItemQuery { include_item_types: vec!["Episode".into()], virtual_items: VirtualItems::Only, ..Default::default() })
        .await
        .unwrap();
    let e = rows.iter().find(|r| r.index_number == Some(2)).unwrap();
    assert_eq!(e.name, "Listed 1x2");
    assert_eq!(e.path, None);
    assert_eq!(e.series_id.as_deref(), Some(series.id.as_str()));
    let season1 = item_of(&h, "Season").await;
    assert_eq!(e.season_id.as_deref(), Some(season1.id.as_str()));
    assert_eq!(e.parent_id.as_deref(), Some(season1.id.as_str()));
    assert_eq!(e.premiere_date.as_deref(), Some("2001-01-12"));
    assert_eq!(e.provider_ids().get("Test").map(String::as_str), Some("12"));

    // The list changed: S02E01 is gone (and its empty virtual season), S01E03 is new.
    let summary = reconcile_missing(&h.state, &series, &list(vec![ep(1, 1), ep(1, 2), ep(1, 3)])).await.unwrap();
    assert_eq!((summary.added, summary.removed), (1, 2));
    assert_eq!(
        children(&h).await,
        [row("Episode", 1, 1, false), row("Episode", 1, 2, true), row("Episode", 1, 3, true), row("Season", 1, 0, false)]
    );
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn remove_all_missing_clears_first() {
    let (h, _, _, series) = setup("missing_remove_all").await;
    reconcile_missing(&h.state, &series, &list(vec![ep(1, 2), ep(2, 1)])).await.unwrap();
    let mut l = list(vec![ep(1, 3)]);
    l.remove_all_missing = true;
    let summary = reconcile_missing(&h.state, &series, &l).await.unwrap();
    assert_eq!((summary.added, summary.removed), (1, 3));
    assert_eq!(children(&h).await, [row("Episode", 1, 1, false), row("Episode", 1, 3, true), row("Season", 1, 0, false)]);
    let empty = EpisodeListResult { remove_all_missing: true, ..Default::default() };
    reconcile_missing(&h.state, &series, &empty).await.unwrap();
    assert_eq!(children(&h).await, [row("Episode", 1, 1, false), row("Season", 1, 0, false)]);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn scan_keeps_virtual_episodes_and_replaces_them_with_files() {
    let (h, _, _, series) = setup("missing_scan").await;
    reconcile_missing(&h.state, &series, &list(vec![ep(1, 1), ep(1, 2), ep(2, 1)])).await.unwrap();
    let lib = h.state.db.get_library(&series.library_id).await.unwrap().unwrap();
    jf_library::scan_library(&h.state.db, &lib, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    assert_eq!(children(&h).await.len(), 5, "a scan keeps virtual items");
    let virtual_season = h
        .state
        .db
        .query_items(&ItemQuery { include_item_types: vec!["Season".into()], virtual_items: VirtualItems::Only, ..Default::default() })
        .await
        .unwrap()
        .0
        .remove(0);

    let show = h.tmp_dir.join("media").join("Show (2001)");
    std::fs::write(show.join("Season 01").join("Show - S01E02.mkv"), b"not really a video").unwrap();
    std::fs::create_dir_all(show.join("Season 02")).unwrap();
    std::fs::write(show.join("Season 02").join("Show - S02E01.mkv"), b"not really a video").unwrap();
    jf_library::scan_library(&h.state.db, &lib, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    assert_eq!(
        children(&h).await,
        [
            row("Episode", 1, 1, false),
            row("Episode", 1, 2, false),
            row("Episode", 2, 1, false),
            row("Season", 1, 0, false),
            row("Season", 2, 0, false),
        ]
    );
    let season2 = h.state.db.get_item_by_id(&virtual_season.id).await.unwrap().expect("the season keeps its id");
    assert!(!season2.is_virtual);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn virtual_items_hidden_by_default_and_shown_with_is_missing() {
    let (h, token, user_id, series) = setup("missing_hidden").await;
    reconcile_missing(&h.state, &series, &list(vec![ep(1, 1), ep(1, 2), ep(2, 1)])).await.unwrap();
    let count = |v: &Value| v["Items"].as_array().unwrap().len();
    let get = |uri: String| {
        let h = &h;
        let token = token.clone();
        async move {
            let (st, v) = h.json_req(Method::GET, &uri, Some(&token), None).await;
            assert_eq!(st, StatusCode::OK, "{uri}");
            v
        }
    };
    let sid = &series.id;
    assert_eq!(count(&get(format!("/Shows/{sid}/Episodes")).await), 1);
    assert_eq!(count(&get(format!("/Shows/{sid}/Seasons")).await), 1);
    let all = get("/Items?Recursive=true&IncludeItemTypes=Episode".into()).await;
    assert_eq!((count(&all), all["TotalRecordCount"].as_i64()), (1, Some(1)));
    let latest = get(format!("/Users/{user_id}/Items/Latest?IncludeItemTypes=Episode")).await;
    assert_eq!(latest.as_array().map(Vec::len), Some(1), "latest has no placeholders");

    let missing = get(format!("/Shows/{sid}/Episodes?IsMissing=true")).await;
    assert_eq!(count(&missing), 2);
    assert_eq!(missing["Items"][0]["LocationType"], "Virtual");
    assert_eq!(missing["Items"][0]["IsMissing"], true);
    assert_eq!(count(&get("/Items?Recursive=true&IncludeItemTypes=Episode&IsMissing=true".into()).await), 2);
    assert_eq!(count(&get("/Items?Recursive=true&IncludeItemTypes=Episode&IsMissing=false".into()).await), 1);
    assert_eq!(count(&get("/Items?Recursive=true&IncludeItemTypes=Episode&LocationTypes=Virtual".into()).await), 2);
    assert_eq!(count(&get("/Items?Recursive=true&IncludeItemTypes=Episode&LocationTypes=FileSystem,Virtual".into()).await), 3);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn user_configuration_shows_missing_episodes() {
    let (h, token, user_id, series) = setup("missing_user_config").await;
    reconcile_missing(&h.state, &series, &list(vec![ep(1, 1), ep(1, 2), ep(2, 1)])).await.unwrap();
    let uri = format!("/Users/{user_id}/Configuration");
    let (st, config) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(config["DisplayMissingEpisodes"], false);
    let (st, _) = h.json_req(Method::POST, &uri, Some(&token), Some(json!({ "DisplayMissingEpisodes": true }))).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, user) = h.json_req(Method::GET, &format!("/Users/{user_id}"), Some(&token), None).await;
    assert_eq!(user["Configuration"]["DisplayMissingEpisodes"], true);

    let sid = &series.id;
    let (_, episodes) = h.json_req(Method::GET, &format!("/Shows/{sid}/Episodes"), Some(&token), None).await;
    assert_eq!(episodes["Items"].as_array().unwrap().len(), 3);
    let (_, seasons) = h.json_req(Method::GET, &format!("/Shows/{sid}/Seasons"), Some(&token), None).await;
    assert_eq!(seasons["Items"].as_array().unwrap().len(), 2);

    // Another user can neither read nor change it.
    let viewer = login_as_viewer(&h, &token).await;
    let (st, _) = h.json_req(Method::POST, &uri, Some(&viewer), Some(json!({ "DisplayMissingEpisodes": false }))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.json_req(Method::GET, &uri, Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn virtual_episode_cannot_be_played() {
    let (h, token, _, series) = setup("missing_play").await;
    reconcile_missing(&h.state, &series, &list(vec![ep(1, 2)])).await.unwrap();
    let (rows, _) = h
        .state
        .db
        .query_items(&ItemQuery { include_item_types: vec!["Episode".into()], virtual_items: VirtualItems::Only, ..Default::default() })
        .await
        .unwrap();
    let id = &rows[0].id;
    for uri in [format!("/Videos/{id}/stream"), format!("/Videos/{id}/master.m3u8")] {
        let (st, _) = h.json_req(Method::GET, &uri, Some(&token), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
    }
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn series_refresh_adds_missing_episodes_from_the_plugin() {
    let h = TestHarness::new("missing_refresh").await;
    let (token, _) = h.complete_setup_and_login().await;
    let listed = json!([
        { "seasonNumber": 1, "episodeNumber": 1, "name": "One" },
        { "seasonNumber": 1, "episodeNumber": 2, "name": "Two" }
    ]);
    tv_library(&h, json!({ "episodes": listed }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    refresh(&h, &token, &series.id).await;
    assert_eq!(children(&h).await, [row("Episode", 1, 1, false), row("Episode", 1, 2, true), row("Season", 1, 0, false)]);
    h.state.plugins.shutdown_all().await;
}
