//! Images from the fake TheTVDB.

mod support;

use jf_plugin_sdk::*;
use serde_json::{json, Value};
use support::fake_tvdb;
use support::plugin::start;

async fn images(h: &jf_plugin_sdk::testing::Harness, kind: &str, lookup: Value, types: Value) -> Vec<RemoteImage> {
    h.client
        .request(methods::IMAGES_LIST, json!({ "kind": kind, "lookup": lookup, "language": "en", "types": types }), None)
        .await
        .unwrap()
}

fn series() -> Value {
    json!({ "name": "Synthetic Show", "providerIds": { "Tvdb": "1001" } })
}

#[tokio::test]
async fn series_images_cover_every_type() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let list = images(&h, "Series", series(), json!([])).await;
    let kinds: Vec<(ImageType, &str, Option<&str>)> =
        list.iter().map(|i| (i.image_type, i.url.rsplit('/').next().unwrap(), i.language.as_deref())).collect();
    assert_eq!(
        kinds,
        [
            (ImageType::Primary, "poster-eng.jpg", Some("en")),
            (ImageType::Primary, "poster-hun.jpg", Some("hu")),
            (ImageType::Backdrop, "background.jpg", None),
            (ImageType::Banner, "banner.jpg", Some("en")),
            (ImageType::Logo, "logo.png", Some("en")),
            (ImageType::Art, "clearart.png", Some("en")),
        ]
    );
    assert_eq!((list[0].width, list[0].height), (Some(680), Some(1000)));
}

#[tokio::test]
async fn invalid_image_urls_are_dropped() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    for i in images(&h, "Series", series(), json!([])).await {
        assert!(i.url.starts_with("https://") && !i.url.ends_with('/'), "{}", i.url);
    }
}

#[tokio::test]
async fn requested_types_filter() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let list = images(&h, "Series", series(), json!(["Backdrop"])).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].image_type, ImageType::Backdrop);
    let movie = images(&h, "Movie", json!({ "name": "x", "providerIds": { "Tvdb": "2001" } }), json!([])).await;
    let kinds: Vec<ImageType> = movie.iter().map(|i| i.image_type).collect();
    assert_eq!(kinds, [ImageType::Primary, ImageType::Logo]);
}

#[tokio::test]
async fn season_images_use_season_artwork() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let lookup = json!({ "name": "Season 1", "indexNumber": 1, "series": series() });
    let list = images(&h, "Season", lookup, json!([])).await;
    let urls: Vec<(ImageType, &str)> = list.iter().map(|i| (i.image_type, i.url.as_str())).collect();
    assert_eq!(
        urls,
        [
            (ImageType::Primary, "https://artworks.example.invalid/seasons/11001-poster.jpg"),
            (ImageType::Banner, "https://artworks.example.invalid/seasons/11001-banner.jpg"),
        ]
    );
}

#[tokio::test]
async fn episode_image_is_primary() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let lookup = json!({ "name": "x", "indexNumber": 1, "parentIndexNumber": 1, "series": series() });
    let list = images(&h, "Episode", lookup, json!([])).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].image_type, ImageType::Primary);
    assert_eq!(list[0].url, "https://artworks.example.invalid/episodes/21001.jpg");
    let none = images(&h, "Episode", json!({ "name": "x", "providerIds": { "Tvdb": "21002" } }), json!([])).await;
    assert!(none.is_empty(), "an episode without an image");
}

#[tokio::test]
async fn person_image() {
    let fake = fake_tvdb().await;
    let h = start(&fake, json!({}), "en").await;
    let list = images(&h, "Person", json!({ "name": "Ada Example", "providerIds": { "Tvdb": "3001" } }), json!([])).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].image_type, ImageType::Primary);
    assert_eq!(list[0].url, "https://artworks.example.invalid/person/3001.jpg");
    assert!(images(&h, "Person", json!({ "name": "Ada Example" }), json!([])).await.is_empty(), "upstream needs the person's id");
}
