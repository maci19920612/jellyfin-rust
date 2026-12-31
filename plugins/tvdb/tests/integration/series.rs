//! Series and season metadata from the fake TheTVDB.

use jf_plugin_sdk::PersonKind;
use serde_json::json;
use crate::support::fake_tvdb;
use crate::support::plugin::{get, search, start};

fn ids(m: &jf_plugin_sdk::ItemMetadata) -> Vec<(String, String)> {
    m.provider_ids.clone().into_iter().collect()
}

#[tokio::test]
async fn series_by_name_maps_all_fields() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let s = get(&h, "Series", json!({ "name": "Synthetic Show", "year": 2001 })).await.expect("found");
    assert_eq!(s.name.as_deref(), Some("Synthetic Show"));
    assert_eq!(s.original_title.as_deref(), Some("Synthetic Show"));
    assert_eq!(s.overview.as_deref(), Some("A show invented for tests."));
    assert_eq!(s.production_year, Some(2001));
    assert_eq!(s.premiere_date.as_deref(), Some("2001-09-14"));
    assert_eq!(s.end_date.as_deref(), Some("2004-05-20"));
    assert_eq!(s.status.as_deref(), Some("Ended"));
    assert_eq!(s.air_days, ["Monday", "Thursday"]);
    assert_eq!(s.air_time.as_deref(), Some("20:00"));
    assert_eq!(s.runtime_ticks, Some(22 * 600_000_000));
    assert_eq!(s.official_rating.as_deref(), Some("TV-PG"), "the rating for the metadata country");
    assert_eq!(s.community_rating, None, "TheTVDB's score is not a rating");
    assert_eq!(s.genres, ["Comedy", "Drama"]);
    assert_eq!(s.studios, ["Example Network", "Example Streaming"]);
    assert!(s.tags.is_empty());
    let people: Vec<(&str, Option<&str>, PersonKind)> =
        s.people.iter().map(|p| (p.name.as_str(), p.role.as_deref(), p.kind)).collect();
    assert_eq!(
        people,
        [("Bob Placeholder", Some("The Neighbour"), PersonKind::Actor), ("Ada Example", Some("Captain Test"), PersonKind::Actor)]
    );
    assert_eq!(s.people[1].provider_ids.get("Tvdb").map(String::as_str), Some("3001"));
    assert_eq!(s.people[1].image_url.as_deref(), Some("https://artworks.example.invalid/person/3001.jpg"));
    assert_eq!(
        ids(&s),
        [
            ("Imdb".to_string(), "tt0000001".to_string()),
            ("Tmdb".to_string(), "5001".to_string()),
            ("Tvdb".to_string(), "1001".to_string()),
            ("TvdbSlug".to_string(), "synthetic-show".to_string()),
            ("Zap2It".to_string(), "EP000001".to_string()),
        ]
    );
    // Known by id next time: no search.
    let searches = fake.count("/search");
    get(&h, "Series", json!({ "name": "Whatever", "providerIds": { "Tvdb": "1001" } })).await.expect("found by id");
    assert_eq!(fake.count("/search"), searches);
    assert!(get(&h, "Series", json!({ "name": "No Such Show" })).await.is_none());
}

#[tokio::test]
async fn series_by_imdb_id_uses_remote_search() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let s = get(&h, "Series", json!({ "name": "Renamed On Disk", "providerIds": { "Imdb": "tt0000001" } })).await.expect("found");
    assert_eq!(s.provider_ids.get("Tvdb").map(String::as_str), Some("1001"));
    assert_eq!(fake.count("/search/remoteid/tt0000001"), 1);
    assert_eq!(fake.count("/search"), 0);
}

#[tokio::test]
async fn hungarian_translation_with_english_fallback() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "fallbackLanguages": ["en"] }), "hu").await;
    let s = get(&h, "Series", json!({ "name": "Synthetic Show" })).await.unwrap();
    assert_eq!(s.name.as_deref(), Some("Szintetikus sorozat"));
    assert_eq!(s.overview.as_deref(), Some("A show invented for tests."), "no Hungarian overview: English");
    assert_eq!(s.official_rating.as_deref(), Some("TV-PG"));

    // Without a fallback there is no overview, unless the original language is allowed.
    let h = start(&fake, json!({}), "hu").await;
    assert_eq!(get(&h, "Series", json!({ "name": "Synthetic Show" })).await.unwrap().overview, None);
    let h = start(&fake, json!({ "fallbackToOriginalLanguage": true }), "hu").await;
    assert_eq!(
        get(&h, "Series", json!({ "name": "Synthetic Show" })).await.unwrap().overview.as_deref(),
        Some("A show invented for tests.")
    );
}

#[tokio::test]
async fn original_title_setting_off_omits_it() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "originalTitle": false }), "en").await;
    let s = get(&h, "Series", json!({ "name": "Synthetic Show" })).await.unwrap();
    assert_eq!(s.original_title, None);
    assert_eq!(s.name.as_deref(), Some("Synthetic Show"));
}

#[tokio::test]
async fn original_country_tag_setting() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "includeOriginalCountryInTags": true }), "en").await;
    let s = get(&h, "Series", json!({ "name": "Synthetic Show" })).await.unwrap();
    assert_eq!(s.tags, ["United States of America"]);
}

#[tokio::test]
async fn series_search_filters_by_year() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let found = search(&h, "Series", "Synthetic Show", Some(2001), json!({})).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].name, "Synthetic Show");
    assert_eq!(found[0].production_year, Some(2001));
    assert_eq!(found[0].provider_ids.get("Tvdb").map(String::as_str), Some("1001"));
    assert_eq!(found[0].provider_ids.get("Imdb").map(String::as_str), Some("tt0000001"));
    assert_eq!(found[0].provider_ids.get("Tmdb").map(String::as_str), Some("5001"));
    assert_eq!(found[0].image_url.as_deref(), Some("https://artworks.example.invalid/series/1001/poster.jpg"));
    let all = search(&h, "Series", "Synthetic Show", None, json!({})).await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].name, "Synthetic Show", "the exact title first");
    let by_id = search(&h, "Series", "anything", None, json!({ "Tvdb": "1001" })).await;
    assert_eq!(by_id[0].provider_ids.get("Tvdb").map(String::as_str), Some("1001"));
}

#[tokio::test]
async fn season_name_only_with_import_setting() {
    let fake = fake_tvdb().await;
    let lookup = json!({ "name": "Season 1", "indexNumber": 1, "series": { "name": "Synthetic Show", "providerIds": { "Tvdb": "1001" } } });
    let h = start(&fake, json!({}), "en").await;
    let s = get(&h, "Season", lookup.clone()).await.expect("found");
    assert_eq!(s.name, None);
    assert_eq!(s.overview.as_deref(), Some("The first season."));
    assert_eq!(s.provider_ids.get("Tvdb").map(String::as_str), Some("11001"));

    let h = start(&fake, json!({ "importSeasonName": true }), "en").await;
    let s = get(&h, "Season", lookup).await.unwrap();
    assert_eq!(s.name.as_deref(), Some("The Beginning"));
    assert_eq!(s.original_title.as_deref(), Some("Season 1"));
    assert!(get(&h, "Season", json!({ "name": "Season 9", "indexNumber": 9, "series": { "name": "x", "providerIds": { "Tvdb": "1001" } } })).await.is_none());
}

#[tokio::test]
async fn season_in_dvd_order_uses_dvd_season() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let lookup = json!({ "name": "Season 2", "indexNumber": 2,
        "series": { "name": "Synthetic Show", "providerIds": { "Tvdb": "1001" }, "displayOrder": "dvd" } });
    let s = get(&h, "Season", lookup).await.expect("found");
    assert_eq!(s.provider_ids.get("Tvdb").map(String::as_str), Some("12002"));
    assert_eq!(s.overview.as_deref(), Some("Second DVD season."));
}

#[tokio::test]
async fn search_series_returns_five_with_images() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let results = crate::support::plugin::search(&h, "Series", "Another Example", None, json!({})).await;
    assert_eq!(results.len(), 5);
    let req = fake.requests().into_iter().find(|r| r.path == "/search").unwrap();
    assert_eq!(req.query.get("limit").map(String::as_str), Some("5"));
    for r in &results {
        assert!(r.image_url.as_deref().is_some_and(|u| u.starts_with("https://artworks.example.invalid/")), "{r:?}");
    }
    let third = results.iter().find(|r| r.name == "Another Example 3").unwrap();
    assert_eq!(third.image_url.as_deref(), Some("https://artworks.example.invalid/series/1103/poster_t.jpg"), "thumbnail when there is no image");
}
