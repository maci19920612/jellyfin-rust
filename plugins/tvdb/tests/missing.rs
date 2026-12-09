//! Full episode lists for missing episodes, from the fake TheTVDB.

mod support;

use jf_plugin_sdk::*;
use serde_json::json;
use support::fake_tvdb;
use support::plugin::start;

async fn list(h: &jf_plugin_sdk::testing::Harness, order: Option<&str>, language: &str) -> EpisodeListResult {
    h.client
        .request(
            methods::EPISODES_LIST,
            json!({ "seriesProviderIds": { "Tvdb": "1001" }, "displayOrder": order, "language": language }),
            None,
        )
        .await
        .unwrap()
}

fn numbers(r: &EpisodeListResult) -> Vec<(i32, i32, Option<&str>)> {
    r.episodes.iter().map(|e| (e.season_number, e.episode_number, e.name.as_deref())).collect()
}

#[tokio::test]
async fn lists_all_episodes_in_order() {
    let fake = fake_tvdb().await;
    fake.set_page_size(2);
    let h = start(&fake, json!({}), "en").await;
    let r = list(&h, None, "en").await;
    assert_eq!(r.seasons, [0, 1, 2]);
    assert_eq!(
        numbers(&r),
        [
            (0, 1, Some("A Holiday Special")),
            (1, 1, Some("Pilot Test")),
            (1, 2, Some("Second Try")),
            (2, 1, Some("Return")),
            (2, 2, Some("The End")),
        ]
    );
    assert!(!r.remove_all_missing);
    let special = &r.episodes[0];
    assert_eq!(special.premiere_date.as_deref(), Some("2002-12-24"));
    assert_eq!(special.provider_ids.get("Tvdb").map(String::as_str), Some("21000"));
    assert_eq!((special.airs_before_season_number, special.airs_before_episode_number), (Some(2), Some(1)));

    // In the series' episode order.
    let dvd = list(&h, Some("dvd"), "en").await;
    assert_eq!(dvd.seasons, [1, 2]);
    assert_eq!(numbers(&dvd)[0], (1, 1, Some("Second Try")));
    assert_eq!(dvd.episodes[0].airs_before_season_number, None);
}

#[tokio::test]
async fn names_are_translated_with_original_fallback() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "hu").await;
    let r = list(&h, None, "hu").await;
    let names: Vec<Option<&str>> = r.episodes.iter().map(|e| e.name.as_deref()).collect();
    assert_eq!(names, [Some("A Holiday Special"), Some("Próbaepizód"), Some("Second Try"), Some("Return"), Some("The End")]);
    assert_eq!(r.episodes[1].overview.as_deref(), Some("Itt kezdődik minden."));
    assert_eq!(fake.count("/series/1001/episodes/official/hun"), 1);
}

#[tokio::test]
async fn specials_excluded_when_setting_off() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "includeMissingSpecials": false }), "en").await;
    let r = list(&h, None, "en").await;
    assert_eq!(r.seasons, [1, 2]);
    assert!(r.episodes.iter().all(|e| e.season_number != 0));
    assert_eq!(r.episodes.len(), 4);
}

#[tokio::test]
async fn remove_all_flag_follows_setting() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "removeAllMissingEpisodesOnRefresh": true }), "en").await;
    let r = list(&h, None, "en").await;
    // As upstream: every placeholder goes, and none are added.
    assert!(r.remove_all_missing);
    assert!(r.episodes.is_empty() && r.seasons.is_empty());
    assert_eq!(fake.count("/series/1001/episodes/official"), 0);
}
