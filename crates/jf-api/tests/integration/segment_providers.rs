//! The segment step: chapter names and plugins with the `segments` capability, run after scans,
//! on refresh and as the Media Segment Scan task. Libraries disable TheMovieDb and TVMaze.

use crate::common::test_plugin::{self, item_of, refresh, OFFLINE};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use jf_api::segments::extract::after_scan;
use jf_db::{ChapterInfo, ItemRow};
use serde_json::{json, Value};

const TICKS: i64 = 10_000_000;

/// The test plugin's manifest with the `segments` capability.
fn segments_manifest() -> String {
    let mut m: Value = serde_json::from_str(&test_plugin::manifest()).unwrap();
    m["capabilities"].as_array_mut().unwrap().push(json!("segments"));
    m.to_string()
}

/// A scanned TV library with one episode (with chapters) and the test plugin running with
/// `settings`; `with_segments` adds the capability to its manifest.
async fn library(h: &TestHarness, settings: Value, with_segments: bool) -> ItemRow {
    let manifest = if with_segments { segments_manifest() } else { test_plugin::manifest() };
    test_plugin::tv_library_with(h, &manifest, settings, &OFFLINE).await;
    let mut episode = item_of(h, "Episode").await;
    let chapters = [(0, "Recap"), (20, "Intro"), (50, "Episode"), (150, "Credits")]
        .map(|(s, name)| ChapterInfo { start_position_ticks: s * TICKS, name: name.into() });
    episode.chapters_json = serde_json::to_string(&chapters).unwrap();
    episode.runtime_ticks = Some(180 * TICKS);
    h.state.db.upsert_item(&episode).await.unwrap();
    episode
}

/// `(provider, type, end in seconds)` of the stored segments.
async fn stored(h: &TestHarness, item: &ItemRow) -> Vec<(String, String, i64)> {
    let mut rows: Vec<_> = h
        .state
        .db
        .list_media_segment_rows(&item.id)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.provider_id, r.segment.segment_type, r.segment.end_ticks / TICKS))
        .collect();
    rows.sort();
    rows
}

fn plugin_rows(rows: &[(String, String, i64)]) -> Vec<(String, i64)> {
    rows.iter()
        .filter(|(p, _, _)| p.starts_with("plugin:"))
        .map(|(_, t, end)| (t.clone(), *end))
        .collect()
}

/// Waits until the task (never run before) has run.
async fn wait_task_done(h: &TestHarness, token: &str, id: &str) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let (_, t) = h.json_req(Method::GET, &format!("/ScheduledTasks/{id}"), Some(token), None).await;
        if t["State"] == "Idle" && !t["LastExecutionResult"].is_null() {
            return t;
        }
        assert!(std::time::Instant::now() < deadline, "task did not finish: {t}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn scans_store_chapter_segments_and_ask_plugins_about_new_items_only() {
    let h = TestHarness::new("segments_scan").await;
    let (token, _) = h.complete_setup_and_login().await;
    let episode = library(&h, json!({ "segmentsCounter": true }), true).await;

    after_scan(&h.state).await;
    let rows = stored(&h, &episode).await;
    let chapters: Vec<_> = rows.iter().filter(|(p, _, _)| p == "chapters").map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(chapters, ["Intro", "Outro", "Recap"]);
    assert_eq!(plugin_rows(&rows), [("Intro".to_string(), 1)], "the plugin's first answer");

    // A second scan does not ask the plugin again.
    after_scan(&h.state).await;
    assert_eq!(plugin_rows(&stored(&h, &episode).await), [("Intro".to_string(), 1)]);

    // A refresh does.
    refresh(&h, &token, &episode.id).await;
    assert_eq!(plugin_rows(&stored(&h, &episode).await), [("Intro".to_string(), 2)]);

    // And so does the task, which is listed with the server's tasks.
    let (st, list) = h.json_req(Method::GET, "/ScheduledTasks", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let task = list.as_array().unwrap().iter().find(|t| t["Key"] == "TaskExtractMediaSegments").unwrap().clone();
    assert_eq!(task["Name"], "Media Segment Scan");
    assert_eq!(task["Category"], "Library");
    let (st, _) = h.json_req(Method::POST, "/ScheduledTasks/Running/TaskExtractMediaSegments", Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let t = wait_task_done(&h, &token, "TaskExtractMediaSegments").await;
    assert_eq!(t["LastExecutionResult"]["Status"], "Completed", "{t}");
    assert_eq!(plugin_rows(&stored(&h, &episode).await), [("Intro".to_string(), 3)]);

    // Clients get the plugin's segment with the chapter ones.
    let (_, segs) = h.json_req(Method::GET, &format!("/MediaSegments/{}", episode.id), Some(&token), None).await;
    let types: Vec<&str> = segs["Items"].as_array().unwrap().iter().map(|s| s["Type"].as_str().unwrap()).collect();
    assert_eq!(types, ["Intro", "Recap", "Intro", "Outro"], "by start, then end");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn plugin_segments_by_file_and_disabled_providers() {
    let h = TestHarness::new("segments_plugin").await;
    let (token, _) = h.complete_setup_and_login().await;
    let intro = json!([{ "type": "Intro", "startTicks": 250_000_000i64, "endTicks": 550_000_000i64 },
                       { "type": "Outro", "startTicks": 10, "endTicks": 5 }]);
    let episode = library(&h, json!({ "segments": { "Show - S01E01.mkv": intro } }), true).await;
    after_scan(&h.state).await;
    assert_eq!(plugin_rows(&stored(&h, &episode).await), [("Intro".to_string(), 55)], "the backwards Outro is dropped");
    let starts = |segs: &Value| -> Vec<i64> {
        segs["Items"].as_array().unwrap().iter().map(|s| s["StartTicks"].as_i64().unwrap() / TICKS).collect()
    };
    let (_, segs) = h.json_req(Method::GET, &format!("/MediaSegments/{}", episode.id), Some(&token), None).await;
    assert_eq!(starts(&segs), [0, 25, 150], "the plugin's Intro instead of the chapter one it overlaps");

    // A library that disables the plugin's provider hides its segments and stops asking it.
    let lib = h.state.db.get_library(&episode.library_id).await.unwrap().unwrap();
    let body = json!({ "Id": lib.id, "LibraryOptions": {
        "DisabledMetadataFetchers": OFFLINE, "DisabledImageFetchers": OFFLINE,
        "DisabledMediaSegmentProviders": ["Test provider"] } });
    let (st, _) = h.json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, segs) = h.json_req(Method::GET, &format!("/MediaSegments/{}", episode.id), Some(&token), None).await;
    assert_eq!(starts(&segs), [0, 20, 150], "only the chapter segments");
    let (_, info) = h.json_req(Method::POST, &format!("/Items/{}/PlaybackInfo", episode.id), Some(&token), Some(json!({}))).await;
    assert_eq!(info["MediaSources"][0]["HasSegments"], true);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn a_disabled_plugin_stays_hidden_while_it_is_stopped() {
    let h = TestHarness::new("segments_disabled_stopped").await;
    let (token, _) = h.complete_setup_and_login().await;
    let intro = json!([{ "type": "Intro", "startTicks": 250_000_000i64, "endTicks": 550_000_000i64 }]);
    let episode = library(&h, json!({ "segments": { "Show - S01E01.mkv": intro } }), true).await;
    after_scan(&h.state).await;
    let lib = h.state.db.get_library(&episode.library_id).await.unwrap().unwrap();
    let body = json!({ "Id": lib.id, "LibraryOptions": { "DisabledMediaSegmentProviders": ["Test provider"] } });
    let (st, _) = h.json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    h.state.plugins.stop(test_plugin::ID).await;
    let (_, segs) = h.json_req(Method::GET, &format!("/MediaSegments/{}", episode.id), Some(&token), None).await;
    let starts: Vec<i64> =
        segs["Items"].as_array().unwrap().iter().map(|s| s["StartTicks"].as_i64().unwrap() / TICKS).collect();
    assert_eq!(starts, [0, 20, 150], "the stopped plugin's Intro stays hidden");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn a_plugin_disabled_or_removed_by_an_admin_stops_counting() {
    let h = TestHarness::new("segments_plugin_removed").await;
    let (token, _) = h.complete_setup_and_login().await;
    let intro = json!([{ "type": "Intro", "startTicks": 250_000_000i64, "endTicks": 550_000_000i64 }]);
    let episode = library(&h, json!({ "segments": { "Show - S01E01.mkv": intro } }), true).await;
    after_scan(&h.state).await;
    let uri = format!("/MediaSegments/{}", episode.id);
    let starts = |segs: serde_json::Value| -> Vec<i64> {
        segs["Items"].as_array().unwrap().iter().map(|s| s["StartTicks"].as_i64().unwrap() / TICKS).collect()
    };
    let (_, segs) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(starts(segs), [0, 25, 150]);

    let disable = format!("/Plugins/{}/1.0.0/Disable", test_plugin::ID);
    let (st, _) = h.json_req(Method::POST, &disable, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, segs) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(starts(segs), [0, 20, 150], "a disabled plugin's Intro is hidden");

    h.state.db.set_plugin_status(test_plugin::ID, "Active").await.unwrap();
    let (_, segs) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(starts(segs), [0, 25, 150]);
    h.state.db.delete_plugin(test_plugin::ID).await.unwrap();
    let (_, segs) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(starts(segs), [0, 20, 150], "an uninstalled plugin's Intro is hidden");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn plugins_without_the_capability_are_not_asked() {
    let h = TestHarness::new("segments_no_capability").await;
    let (_token, _) = h.complete_setup_and_login().await;
    let episode = library(&h, json!({ "segmentsCounter": true }), false).await;
    after_scan(&h.state).await;
    assert!(plugin_rows(&stored(&h, &episode).await).is_empty());
    let asked = h.state.db.segment_runs_for_provider(&format!("plugin:{}", test_plugin::NID)).await.unwrap();
    assert!(asked.is_empty());
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn a_failing_plugin_is_asked_again_at_the_next_scan() {
    let h = TestHarness::new("segments_fail").await;
    let (_token, _) = h.complete_setup_and_login().await;
    let episode = library(&h, json!({ "segmentsCounter": true, "segmentsFail": true }), true).await;
    let provider = format!("plugin:{}", test_plugin::NID);
    after_scan(&h.state).await;
    assert!(plugin_rows(&stored(&h, &episode).await).is_empty());
    assert!(h.state.db.segment_runs_for_provider(&provider).await.unwrap().is_empty(), "not marked as answered");

    let settings = json!({ "segmentsCounter": true });
    h.state.db.set_plugin_config(test_plugin::ID, &settings.to_string()).await.unwrap();
    h.state.plugins.restart(test_plugin::ID).await.unwrap();
    after_scan(&h.state).await;
    assert_eq!(plugin_rows(&stored(&h, &episode).await), [("Intro".to_string(), 1)]);
    assert!(h.state.db.segment_runs_for_provider(&provider).await.unwrap().contains(&episode.id));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn a_scan_during_a_segment_run_runs_its_step_afterwards() {
    let h = TestHarness::new("segments_scan_waits").await;
    let (_token, _) = h.complete_setup_and_login().await;
    let episode = library(&h, json!({}), true).await;
    let provider = format!("plugin:{}", test_plugin::NID);
    assert!(h.state.tasks.mark_running("TaskExtractMediaSegments").await, "a run is going");
    jf_api::segments::extract::spawn_after_scan(&h.state);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(h.state.db.segment_runs_for_provider(&provider).await.unwrap().is_empty());
    h.state.tasks.mark_finished("TaskExtractMediaSegments", String::new(), None).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !h.state.db.segment_runs_for_provider(&provider).await.unwrap().contains(&episode.id) {
        assert!(std::time::Instant::now() < deadline, "the scan's step ran after the other run");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn library_scans_run_the_segment_step() {
    let h = TestHarness::new("segments_scan_task").await;
    let (token, _) = h.complete_setup_and_login().await;
    let episode = library(&h, json!({}), true).await;
    assert!(stored(&h, &episode).await.is_empty());
    let (st, _) = h.json_req(Method::POST, "/ScheduledTasks/Running/RefreshLibrary", Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    wait_task_done(&h, &token, "RefreshLibrary").await;
    // The step runs after the scan in the background, shown as the Media Segment Scan task running
    // but not recorded as a run of it. The rescan probes the file again (it has no chapters), so
    // only the plugin having been asked shows that it ran.
    let provider = format!("plugin:{}", test_plugin::NID);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !h.state.db.segment_runs_for_provider(&provider).await.unwrap().contains(&episode.id) {
        assert!(std::time::Instant::now() < deadline, "the segment step did not run");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    loop {
        let (_, t) = h.json_req(Method::GET, "/ScheduledTasks/TaskExtractMediaSegments", Some(&token), None).await;
        if t["State"] == "Idle" {
            assert!(t["LastExecutionResult"].is_null(), "{t}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "task did not finish: {t}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    h.state.plugins.shutdown_all().await;
}
