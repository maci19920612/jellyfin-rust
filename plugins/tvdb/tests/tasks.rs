//! The TVDB plugin's scheduled tasks, against the fake TheTVDB.

mod support;

use jf_plugin_sdk::*;
use serde_json::json;
use support::fake_tvdb;
use support::plugin::{search, start};

async fn run(h: &jf_plugin_sdk::testing::Harness, key: &str) -> TaskRunResult {
    h.client.request(methods::TASKS_RUN, json!({ "key": key, "progressToken": "t1" }), None).await.unwrap()
}

fn targets(r: &TaskRunResult) -> Vec<(ItemKind, String)> {
    r.refresh.iter().map(|t| (t.kind, t.provider_ids.get("Tvdb").cloned().unwrap_or_default())).collect()
}

#[tokio::test]
async fn update_task_returns_changed_series_when_enabled() {
    let fake = fake_tvdb().await;
    let settings = json!({ "updateSeriesScheduledTask": true, "updateMovieScheduledTask": true, "updatePersonScheduledTask": true, "metadataUpdateInHours": 2 });
    let mut h = start(&fake, settings, "en").await;
    let result = run(&h, "CheckForMetadataUpdates").await;
    assert_eq!(
        targets(&result),
        [(ItemKind::Series, "1001".to_owned()), (ItemKind::Movie, "2001".to_owned()), (ItemKind::Person, "3001".to_owned())]
    );
    let series = fake.requests().into_iter().find(|r| r.path == "/updates" && r.query.get("type").map(String::as_str) == Some("series")).unwrap();
    assert_eq!(series.query.get("action").map(String::as_str), Some("update"));
    let since: i64 = series.query.get("since").unwrap().parse().unwrap();
    let expected = chrono::Utc::now().timestamp() - 2 * 3600;
    assert!((since - expected).abs() < 120, "since {since}, expected about {expected}");
    let mut percents = Vec::new();
    while let Ok((method, params)) = h.notifications.try_recv() {
        if method == methods::PROGRESS {
            assert_eq!(params["token"], "t1");
            percents.push(params["percent"].as_f64().unwrap());
        }
    }
    assert_eq!(percents, [0.0, 10.0, 100.0]);
}

#[tokio::test]
async fn update_task_returns_nothing_when_toggles_off() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let result = run(&h, "CheckForMetadataUpdates").await;
    assert!(result.refresh.is_empty());
    assert_eq!(fake.count("/updates"), 0);
}

#[tokio::test]
async fn purge_task_clears_cache() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    search(&h, "Series", "Synthetic Show", None, json!({})).await;
    search(&h, "Series", "Synthetic Show", None, json!({})).await;
    assert_eq!(fake.count("/search"), 1, "cached");
    let result = run(&h, "PurgeCache").await;
    assert!(result.refresh.is_empty());
    search(&h, "Series", "Synthetic Show", None, json!({})).await;
    assert_eq!(fake.count("/search"), 2, "asked again after the purge");
    let err = h.client.request::<TaskRunResult>(methods::TASKS_RUN, json!({ "key": "Nope", "progressToken": "t2" }), None).await;
    assert!(err.is_err(), "unknown task");
}
