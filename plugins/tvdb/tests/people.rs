//! People from the fake TheTVDB.

mod support;

use serde_json::json;
use support::fake_tvdb;
use support::plugin::{get, search, start};

#[tokio::test]
async fn person_maps_biography_dates_and_place() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let p = get(&h, "Person", json!({ "name": "Ada Example" })).await.expect("found by name");
    assert_eq!(p.name.as_deref(), Some("Ada Example"));
    assert_eq!(p.overview.as_deref(), Some("Ada Example is an actor invented for tests."));
    assert_eq!(p.premiere_date.as_deref(), Some("1970-03-04"));
    assert_eq!(p.end_date, None);
    assert_eq!(p.production_locations, ["Exampleville, Testland"]);
    let ids: Vec<(&str, &str)> = p.provider_ids.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(ids, [("Imdb", "nm0000001"), ("Tmdb", "7001"), ("Tvdb", "3001")]);

    // By IMDb id, in Hungarian.
    let h = start(&fake, json!({}), "hu").await;
    let p = get(&h, "Person", json!({ "name": "Someone Else", "providerIds": { "Imdb": "nm0000001" } })).await.unwrap();
    assert_eq!(p.overview.as_deref(), Some("Ada Example egy tesztekhez kitalált színész."));
    assert_eq!(fake.count("/search/remoteid/nm0000001"), 1);

    let results = search(&h, "Person", "Ada", None, json!({})).await;
    assert_eq!(results[0].name, "Ada Example");
    assert_eq!(results[0].provider_ids.get("Tvdb").map(String::as_str), Some("3001"));
    assert!(get(&h, "Person", json!({ "name": "Nobody Known" })).await.is_none());
}
