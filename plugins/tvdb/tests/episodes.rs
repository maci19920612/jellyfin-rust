//! Episodes in every display order, and movies, from the fake TheTVDB.

mod support;

use jf_plugin_sdk::PersonKind;
use serde_json::{json, Value};
use support::fake_tvdb;
use support::plugin::{get, start};

fn series(order: Option<&str>) -> Value {
    json!({ "name": "Synthetic Show", "providerIds": { "Tvdb": "1001" }, "displayOrder": order })
}

fn tvdb(m: &jf_plugin_sdk::ItemMetadata) -> Option<&str> {
    m.provider_ids.get("Tvdb").map(String::as_str)
}

#[tokio::test]
async fn episode_in_aired_order() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "Show - S01E01", "indexNumber": 1, "parentIndexNumber": 1, "series": series(None) }))
        .await
        .expect("found");
    assert_eq!(tvdb(&e), Some("21001"));
    assert_eq!(e.name.as_deref(), Some("Pilot Test"));
    assert_eq!(e.original_title.as_deref(), Some("Pilot Test"));
    assert_eq!(e.overview.as_deref(), Some("Where it all starts."));
    assert_eq!(e.premiere_date.as_deref(), Some("2001-09-14"));
    assert_eq!(e.production_year, Some(2001));
    assert_eq!((e.parent_index_number, e.index_number), (Some(1), Some(1)));
    assert_eq!(e.provider_ids.get("Imdb").map(String::as_str), Some("tt0000011"));
    let req = fake.requests().into_iter().find(|r| r.path == "/series/1001/episodes/official").unwrap();
    assert_eq!(req.query.get("season").map(String::as_str), Some("1"));
    assert_eq!(req.query.get("episodeNumber").map(String::as_str), Some("1"));
    // By its own id next time.
    let again = get(&h, "Episode", json!({ "name": "x", "providerIds": { "Tvdb": "21002" } })).await.unwrap();
    assert_eq!(again.name.as_deref(), Some("Second Try"));
}

#[tokio::test]
async fn episode_in_dvd_order() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "x", "indexNumber": 1, "parentIndexNumber": 1, "series": series(Some("dvd")) })).await.unwrap();
    assert_eq!(tvdb(&e), Some("21002"));
    assert_eq!(fake.count("/series/1001/episodes/dvd"), 1);
}

#[tokio::test]
async fn episode_in_absolute_order_maps_to_season_one() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "Show - 003", "indexNumber": 3, "parentIndexNumber": 2, "series": series(Some("absolute")) }))
        .await
        .unwrap();
    assert_eq!(tvdb(&e), Some("21003"));
    let req = fake.requests().into_iter().find(|r| r.path == "/series/1001/episodes/absolute").unwrap();
    assert_eq!(req.query.get("season").map(String::as_str), Some("1"));
    assert_eq!(req.query.get("episodeNumber").map(String::as_str), Some("3"));
}

#[tokio::test]
async fn absolute_special_stays_in_season_zero() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "x", "indexNumber": 1, "parentIndexNumber": 0, "series": series(Some("absolute")) })).await.unwrap();
    assert_eq!(tvdb(&e), Some("21000"));
    assert_eq!(fake.count("/series/1001/episodes/absolute"), 0, "specials are looked up in aired order");
}

#[tokio::test]
async fn episode_by_air_date_when_no_number() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "Show 2001-09-21", "premiereDate": "2001-09-21", "series": series(None) })).await.unwrap();
    assert_eq!(tvdb(&e), Some("21002"));
    let req = fake.requests().into_iter().find(|r| r.path == "/series/1001/episodes/official").unwrap();
    assert_eq!(req.query.get("airDate").map(String::as_str), Some("2001-09-21"));
    assert!(get(&h, "Episode", json!({ "name": "x", "series": series(None) })).await.is_none(), "no number and no date");
}

#[tokio::test]
async fn episode_people_kinds() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "x", "providerIds": { "Tvdb": "21001" } })).await.unwrap();
    let people: Vec<(&str, PersonKind, Option<&str>)> = e.people.iter().map(|p| (p.name.as_str(), p.kind, p.role.as_deref())).collect();
    assert_eq!(
        people,
        [
            ("Cleo Director", PersonKind::Director, None),
            ("Dan Writer", PersonKind::Writer, None),
            ("Eve Guest", PersonKind::GuestStar, Some("Visitor")),
            ("Ada Example", PersonKind::Actor, Some("Captain Test")),
        ]
    );
    assert_eq!(e.people[2].provider_ids.get("Tvdb").map(String::as_str), Some("3005"));
}

#[tokio::test]
async fn specials_have_airs_before_after() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let e = get(&h, "Episode", json!({ "name": "x", "indexNumber": 1, "parentIndexNumber": 0, "series": series(None) })).await.unwrap();
    assert_eq!(tvdb(&e), Some("21000"));
    assert_eq!(e.airs_before_season_number, Some(2));
    assert_eq!(e.airs_before_episode_number, Some(1));
    // Only the aired order places specials.
    let e = get(&h, "Episode", json!({ "name": "x", "providerIds": { "Tvdb": "21000" }, "series": series(Some("dvd")) })).await.unwrap();
    assert_eq!(e.airs_before_season_number, None);
}

#[tokio::test]
async fn movie_maps_all_fields() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({ "includeOriginalCountryInTags": true }), "en").await;
    let m = get(&h, "Movie", json!({ "name": "Synthetic Movie", "year": 2008 })).await.expect("found");
    assert_eq!(m.name.as_deref(), Some("Synthetic Movie"));
    assert_eq!(m.original_title.as_deref(), Some("Synthetic Movie"));
    assert_eq!(m.overview.as_deref(), Some("A film invented for tests."));
    assert_eq!(m.production_year, Some(2008));
    assert_eq!(m.premiere_date.as_deref(), Some("2008-05-01"));
    assert_eq!(m.runtime_ticks, Some(101 * 600_000_000));
    assert_eq!(m.official_rating.as_deref(), Some("PG-13"));
    assert_eq!(m.genres, ["Science Fiction"]);
    assert_eq!(m.studios, ["Example Studios"]);
    assert_eq!(m.tags, ["United States of America"]);
    let people: Vec<(&str, PersonKind)> = m.people.iter().map(|p| (p.name.as_str(), p.kind)).collect();
    assert_eq!(
        people,
        [
            ("Ada Example", PersonKind::Actor),
            ("Cleo Director", PersonKind::Director),
            ("Dan Writer", PersonKind::Writer),
            ("Frank Producer", PersonKind::Producer),
        ]
    );
    assert_eq!(m.people[0].role.as_deref(), Some("Doctor Sample"));
    assert_eq!(m.people[0].image_url.as_deref(), Some("https://artworks.example.invalid/person/3001.jpg"));
    let ids: Vec<(&str, &str)> = m.provider_ids.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        ids,
        [("Imdb", "tt0000002"), ("Tmdb", "6001"), ("Tvdb", "2001"), ("TvdbCollection", "880"), ("TvdbSlug", "synthetic-movie"), ("Zap2It", "MV000001")]
    );
}

#[tokio::test]
async fn movie_by_tmdb_id() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let m = get(&h, "Movie", json!({ "name": "Renamed", "providerIds": { "Tmdb": "6001" } })).await.unwrap();
    assert_eq!(tvdb(&m), Some("2001"));
    assert_eq!(fake.count("/search/remoteid/6001"), 1);
    assert_eq!(fake.count("/search"), 0);
}
