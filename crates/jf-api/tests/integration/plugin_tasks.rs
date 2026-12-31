//! Plugin scheduled tasks: listed with the server's tasks, run through `tasks.run`, and the
//! items they name refreshed. Libraries disable TheMovieDb and TVMaze.

use crate::common::test_plugin::{item_of, refresh, tv_library, NID, OFFLINE};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use serde_json::{json, Value};

fn task_id() -> String {
    format!("{NID}.Sync")
}

async fn task(h: &TestHarness, token: &str) -> Value {
    let (st, t) = h.json_req(Method::GET, &format!("/ScheduledTasks/{}", task_id()), Some(token), None).await;
    assert_eq!(st, StatusCode::OK);
    t
}

async fn wait_idle(h: &TestHarness, token: &str) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let t = task(h, token).await;
        if t["State"] == "Idle" && !t["LastExecutionResult"].is_null() {
            return t;
        }
        assert!(std::time::Instant::now() < deadline, "task did not finish: {t}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn plugin_tasks_appear_in_scheduled_tasks() {
    let h = TestHarness::new("plugin_tasks_list").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let (st, list) = h.json_req(Method::GET, "/ScheduledTasks", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let t = list.as_array().unwrap().iter().find(|t| t["Key"] == task_id().as_str()).expect("the plugin's task is listed").clone();
    assert_eq!(t["Name"], "Test sync");
    assert_eq!(t["Category"], "Test plugin");
    assert_eq!(t["Description"], "Refreshes what the test plugin says changed.");
    assert_eq!(t["Triggers"], json!([{ "Type": "IntervalTrigger", "IntervalTicks": 6i64 * 3600 * 10_000_000 }]));
    assert!(list.as_array().unwrap().iter().any(|t| t["Key"] == "RefreshLibrary"), "built-in tasks stay");

    // A stopped plugin's tasks go away.
    h.state.plugins.stop(crate::common::test_plugin::ID).await;
    let (_, list) = h.json_req(Method::GET, "/ScheduledTasks", Some(&token), None).await;
    assert!(!list.as_array().unwrap().iter().any(|t| t["Key"] == task_id().as_str()));
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn running_plugin_task_refreshes_matching_items() {
    let h = TestHarness::new("plugin_tasks_run").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    // A refresh gives the series the test plugin's id, Test=42.
    refresh(&h, &token, &series.id).await;
    let before = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_eq!(before.provider_ids().get("Test").map(String::as_str), Some("42"));
    let episode = item_of(&h, "Episode").await;

    let (st, _) = h.json_req(Method::POST, &format!("/ScheduledTasks/Running/{}", task_id()), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let t = wait_idle(&h, &token).await;
    assert_eq!(t["LastExecutionResult"]["Status"], "Completed", "{t}");
    let after = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_ne!(after.date_modified, before.date_modified, "the series was refreshed");
    let episode_after = h.state.db.get_item_by_id(&episode.id).await.unwrap().unwrap();
    assert_eq!(episode_after.date_modified, episode.date_modified, "only the named item");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn task_progress_is_reported() {
    let h = TestHarness::new("plugin_tasks_progress").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "taskDelayMs": 1500 }), &OFFLINE).await;
    let (st, _) = h.json_req(Method::POST, &format!("/ScheduledTasks/Running/{}", task_id()), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let t = task(&h, &token).await;
        assert_eq!(t["State"], "Running", "{t}");
        if t["CurrentProgressPercentage"].as_f64() == Some(45.0) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no progress: {t}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let t = wait_idle(&h, &token).await;
    assert_eq!(t["CurrentProgressPercentage"], Value::Null);
    h.state.plugins.shutdown_all().await;
}
