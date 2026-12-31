//! Item and field locks: the editor sets them, refreshes respect them.

use crate::common::test_plugin::{item_of, tv_library, OFFLINE};
use crate::common::{mk_item_row, ScratchDir, TestHarness};
use http::{Method, StatusCode};
use serde_json::json;

/// An episode whose file and NFO live in the harness's temp folder.
/// An episode with an NFO in `media`: the server opens media files only outside its data dir.
async fn episode_with_nfo(h: &TestHarness, media: &ScratchDir, id: &str) -> std::path::PathBuf {
    let lib = h
        .state
        .db
        .create_library("Shows", "tvshows", &[media.path().to_string_lossy().to_string()])
        .await
        .unwrap();
    let file = media.path().join(format!("{id}.mkv"));
    std::fs::write(&file, b"dummy").unwrap();
    std::fs::write(
        file.with_extension("nfo"),
        "<episodedetails><title>NFO title</title><plot>NFO overview</plot></episodedetails>",
    )
    .unwrap();
    let mut row = mk_item_row(id, &lib.id, "Episode", "Stored name");
    row.path = Some(file.to_string_lossy().to_string());
    row.overview = Some("Stored overview".into());
    h.state.db.upsert_item(&row).await.unwrap();
    file
}

#[tokio::test]
async fn edit_sets_and_returns_lock_data() {
    let h = TestHarness::new("locks_edit").await;
    let (token, _) = h.complete_setup_and_login().await;
    let media = ScratchDir::new("locks_edit");
    episode_with_nfo(&h, &media, "aa01").await;

    let (st, item) = h.json_req(Method::GET, "/Items/aa01", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(item["LockData"], json!(false));
    assert_eq!(item["LockedFields"], json!([]));

    let body = json!({ "LockData": true, "LockedFields": ["Overview"] });
    let (st, _) = h.json_req(Method::POST, "/Items/aa01", Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (_, item) = h.json_req(Method::GET, "/Items/aa01", Some(&token), None).await;
    assert_eq!(item["LockData"], json!(true));
    assert_eq!(item["LockedFields"], json!(["Overview"]));

    // Sending only LockData keeps the field locks.
    let (st, _) = h
        .json_req(Method::POST, "/Items/aa01", Some(&token), Some(json!({ "LockData": false })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, item) = h.json_req(Method::GET, "/Items/aa01", Some(&token), None).await;
    assert_eq!(item["LockData"], json!(false));
    assert_eq!(item["LockedFields"], json!(["Overview"]));
}

#[tokio::test]
async fn edit_on_locked_item_still_saves() {
    let h = TestHarness::new("locks_edit_locked").await;
    let (token, _) = h.complete_setup_and_login().await;
    let media = ScratchDir::new("locks_edit_locked");
    episode_with_nfo(&h, &media, "aa02").await;
    let locks = jf_db::ItemLocks {
        is_locked: true,
        locked_fields: vec!["Name".into()],
    };
    h.state.db.set_item_locks("aa02", &locks).await.unwrap();

    let (st, _) = h
        .json_req(Method::POST, "/Items/aa02", Some(&token), Some(json!({ "Name": "Edited" })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let item = h.state.db.get_item_by_id("aa02").await.unwrap().unwrap();
    assert_eq!(item.name, "Edited");
    assert_eq!(h.state.db.get_item_locks("aa02").await.unwrap(), locks);
}

#[tokio::test]
async fn refresh_leaves_locked_item_untouched() {
    let h = TestHarness::new("locks_refresh").await;
    let (token, _) = h.complete_setup_and_login().await;
    let media = ScratchDir::new("locks_refresh");
    let file = episode_with_nfo(&h, &media, "aa03").await;
    std::fs::write(media.path().join("aa03-thumb.jpg"), b"img").unwrap();
    let mut row = h.state.db.get_item_by_id("aa03").await.unwrap().unwrap();
    row.overview = None;
    h.state.db.upsert_item(&row).await.unwrap();
    let locks = jf_db::ItemLocks {
        is_locked: true,
        locked_fields: vec![],
    };
    h.state.db.set_item_locks("aa03", &locks).await.unwrap();

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Items/aa03/Refresh?MetadataRefreshMode=FullRefresh&ReplaceAllImages=true",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let item = h.state.db.get_item_by_id("aa03").await.unwrap().unwrap();
    assert_eq!(item.overview, None);
    assert!(h.state.db.get_item_images("aa03").await.unwrap().is_empty());
    assert!(file.exists());
}

#[tokio::test]
async fn full_refresh_keeps_locked_field() {
    let h = TestHarness::new("locks_full_refresh").await;
    let (token, _) = h.complete_setup_and_login().await;
    let media = ScratchDir::new("locks_full_refresh");
    episode_with_nfo(&h, &media, "aa04").await;
    let mut row = h.state.db.get_item_by_id("aa04").await.unwrap().unwrap();
    row.production_year = Some(1999);
    h.state.db.upsert_item(&row).await.unwrap();
    std::fs::write(
        media.path().join("aa04.nfo"),
        "<episodedetails><plot>NFO overview</plot><year>2005</year></episodedetails>",
    )
    .unwrap();
    let locks = jf_db::ItemLocks {
        is_locked: false,
        locked_fields: vec!["Overview".into()],
    };
    h.state.db.set_item_locks("aa04", &locks).await.unwrap();

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Items/aa04/Refresh?ReplaceAllMetadata=true",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let item = h.state.db.get_item_by_id("aa04").await.unwrap().unwrap();
    assert_eq!(item.overview.as_deref(), Some("Stored overview"));
    assert_eq!(item.production_year, Some(2005));
}

/// Field locks hold against plugin metadata too: a locked cast keeps its people, without the
/// provider's ids for its own cast, and locked tags keep theirs; other fields still update.
#[tokio::test]
async fn field_locks_hold_against_plugin_metadata() {
    let h = TestHarness::new("locks_plugin").await;
    let (token, _) = h.complete_setup_and_login().await;
    let people = json!([{ "name": "Ada Example", "type": "Actor", "providerIds": { "Test": "p1" } }]);
    tv_library(&h, json!({ "people": people }), &OFFLINE).await;
    let mut episode = item_of(&h, "Episode").await;
    episode.people_json = json!([{ "Name": "Own Actor", "Type": "Actor" }]).to_string();
    episode.tags_json = json!(["Mine"]).to_string();
    h.state.db.upsert_item(&episode).await.unwrap();
    let locks = jf_db::ItemLocks { is_locked: false, locked_fields: vec!["Cast".into(), "Tags".into()] };
    h.state.db.set_item_locks(&episode.id, &locks).await.unwrap();

    let uri = format!("/Items/{}/Refresh?MetadataRefreshMode=FullRefresh", episode.id);
    let (st, _) = h.json_req(Method::POST, &uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let after = h.state.db.get_item_by_id(&episode.id).await.unwrap().unwrap();
    assert_eq!(after.overview.as_deref(), Some("From the test plugin"));
    assert_eq!(after.tags(), ["Mine"]);
    let links = h.state.db.item_people(&episode.id).await.unwrap();
    let names: Vec<&str> = links.iter().map(|(_, p)| p.name.as_str()).collect();
    assert_eq!(names, ["Own Actor"]);
    assert!(links[0].1.provider_ids().is_empty(), "{:?}", links[0].1.provider_ids());
    h.state.plugins.shutdown_all().await;
}
