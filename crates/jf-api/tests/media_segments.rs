//! `/MediaSegments`, `HasSegments` and the library's segment options.

mod common;

use common::TestHarness;
use http::{Method, StatusCode};
use jf_db::{ChapterInfo, ItemRow, LibraryRow};
use serde_json::{json, Value};

const TICKS: i64 = 10_000_000;

/// A TV library (not scanned) and an episode in it with `chapters` (names at 0, 20, 50, 150
/// and 170 s of a 180 s file).
async fn episode(h: &TestHarness, id: &str, names: &[&str]) -> (LibraryRow, ItemRow) {
    let lib = match h.state.db.get_library_by_name("Shows").await.unwrap() {
        Some(lib) => lib,
        None => h.state.db.create_library("Shows", "tvshows", &[]).await.unwrap(),
    };
    let starts = [0, 20, 50, 150, 170];
    let chapters: Vec<ChapterInfo> = names
        .iter()
        .zip(starts)
        .map(|(name, s)| ChapterInfo { start_position_ticks: s * TICKS, name: name.to_string() })
        .collect();
    let item = ItemRow {
        id: id.into(),
        library_id: lib.id.clone(),
        item_type: "Episode".into(),
        name: "Episode".into(),
        sort_name: "episode".into(),
        path: Some(format!("/nowhere/Show/Season 01/{id}.mkv")),
        container: Some("mkv".into()),
        runtime_ticks: Some(180 * TICKS),
        chapters_json: serde_json::to_string(&chapters).unwrap(),
        ..Default::default()
    };
    h.state.db.upsert_item(&item).await.unwrap();
    (lib, item)
}

const E01: &str = "e0100000000000000000000000000001";
const E03: &str = "e0300000000000000000000000000003";
const NAMED: [&str; 5] = ["Recap", "Intro", "Episode", "Credits", "Preview"];

async fn segments(h: &TestHarness, token: &str, uri: &str) -> Vec<Value> {
    let (st, body) = h.json_req(Method::GET, uri, Some(token), None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["TotalRecordCount"].as_i64().unwrap() as usize, body["Items"].as_array().unwrap().len());
    body["Items"].as_array().unwrap().clone()
}

fn types(items: &[Value]) -> Vec<&str> {
    items.iter().map(|s| s["Type"].as_str().unwrap()).collect()
}

fn is_guid(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

#[tokio::test]
async fn chapter_segments_have_stable_guid_ids() {
    let h = TestHarness::new("segments_guid").await;
    let (token, _) = h.complete_setup_and_login().await;
    episode(&h, E01, &NAMED).await;

    let first = segments(&h, &token, &format!("/MediaSegments/{E01}")).await;
    assert_eq!(types(&first), ["Recap", "Intro", "Outro", "Preview"]);
    for seg in &first {
        let id = seg["Id"].as_str().unwrap();
        assert!(is_guid(id), "{id} is a GUID");
        assert_eq!(seg["ItemId"], E01);
    }
    let again = segments(&h, &token, &format!("/MediaSegments/{E01}")).await;
    assert_eq!(first, again, "the same ids on every request");
    assert_eq!(first[1]["StartTicks"], 20 * TICKS);
    assert_eq!(first[1]["EndTicks"], 50 * TICKS);
}

#[tokio::test]
async fn include_segment_types_filters() {
    let h = TestHarness::new("segments_filter").await;
    let (token, _) = h.complete_setup_and_login().await;
    episode(&h, E01, &NAMED).await;

    let intro = segments(&h, &token, &format!("/MediaSegments/{E01}?includeSegmentTypes=Intro")).await;
    assert_eq!(types(&intro), ["Intro"]);
    let both = segments(&h, &token, &format!("/MediaSegments/{E01}?includeSegmentTypes=Intro,Outro")).await;
    assert_eq!(types(&both), ["Intro", "Outro"]);
    let repeated = format!("/MediaSegments/{E01}?includeSegmentTypes=Recap&IncludeSegmentTypes=preview");
    assert_eq!(types(&segments(&h, &token, &repeated).await), ["Recap", "Preview"]);
    let numbers = format!("/MediaSegments/{E01}?includeSegmentTypes=5");
    assert_eq!(types(&segments(&h, &token, &numbers).await), ["Intro"], "upstream's number for Intro");
    let none = segments(&h, &token, &format!("/MediaSegments/{E01}?includeSegmentTypes=Commercial")).await;
    assert!(none.is_empty());
}

#[tokio::test]
async fn stored_and_chapter_segments_are_merged() {
    let h = TestHarness::new("segments_merge").await;
    let (token, _) = h.complete_setup_and_login().await;
    episode(&h, E01, &NAMED).await;

    // Unknown is accepted; the chapter segments stay.
    let body = json!([
        { "Type": "Unknown", "StartTicks": 60 * TICKS, "EndTicks": 70 * TICKS },
        { "Type": "Commercial", "StartTicks": 100 * TICKS, "EndTicks": 110 * TICKS },
        { "Type": "Nonsense", "StartTicks": 1, "EndTicks": 2 }
    ]);
    let (st, _) = h.json_req(Method::POST, &format!("/MediaSegments/{E01}"), Some(&token), Some(body)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let all = segments(&h, &token, &format!("/MediaSegments/{E01}")).await;
    assert_eq!(types(&all), ["Recap", "Intro", "Unknown", "Commercial", "Outro", "Preview"]);
    assert!(all.iter().all(|s| is_guid(s["Id"].as_str().unwrap())));

    // A stored segment equal to a chapter one is listed once.
    let same = json!([{ "Type": "Intro", "StartTicks": 20 * TICKS, "EndTicks": 50 * TICKS }]);
    h.json_req(Method::POST, &format!("/MediaSegments/{E01}"), Some(&token), Some(same)).await;
    let all = segments(&h, &token, &format!("/MediaSegments/{E01}")).await;
    assert_eq!(types(&all), ["Recap", "Intro", "Outro", "Preview"]);

    // A corrected Intro takes the place of the chapter Intro it overlaps.
    let corrected = json!([{ "Type": "Intro", "StartTicks": 22 * TICKS, "EndTicks": 52 * TICKS }]);
    h.json_req(Method::POST, &format!("/MediaSegments/{E01}"), Some(&token), Some(corrected)).await;
    let all = segments(&h, &token, &format!("/MediaSegments/{E01}")).await;
    assert_eq!(types(&all), ["Recap", "Intro", "Outro", "Preview"]);
    assert_eq!(all[1]["StartTicks"], 22 * TICKS);
}

#[tokio::test]
async fn has_segments_on_media_sources() {
    let h = TestHarness::new("segments_has").await;
    let (token, user_id) = h.complete_setup_and_login().await;
    episode(&h, E01, &NAMED).await;
    episode(&h, E03, &[]).await;

    for (id, expected) in [(E01, true), (E03, false)] {
        let (st, info) = h.json_req(Method::POST, &format!("/Items/{id}/PlaybackInfo"), Some(&token), Some(json!({}))).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(info["MediaSources"][0]["HasSegments"], expected, "PlaybackInfo of {id}");
        let (_, item) = h.json_req(Method::GET, &format!("/Users/{user_id}/Items/{id}"), Some(&token), None).await;
        assert_eq!(item["MediaSources"][0]["HasSegments"], expected, "item {id}");
    }
    let (_, list) = h
        .json_req(Method::GET, &format!("/Items?Recursive=true&IncludeItemTypes=Episode&Fields=MediaSources"), Some(&token), None)
        .await;
    let by_id = |id: &str| list["Items"].as_array().unwrap().iter().find(|i| i["Id"] == id).cloned().unwrap();
    assert_eq!(by_id(E01)["MediaSources"][0]["HasSegments"], true);
    assert_eq!(by_id(E03)["MediaSources"][0]["HasSegments"], false);

    // A stored segment gives E03 segments too.
    let body = json!([{ "Type": "Intro", "StartTicks": 0, "EndTicks": 30 * TICKS }]);
    h.json_req(Method::POST, &format!("/MediaSegments/{E03}"), Some(&token), Some(body)).await;
    let (_, info) = h.json_req(Method::POST, &format!("/Items/{E03}/PlaybackInfo"), Some(&token), Some(json!({}))).await;
    assert_eq!(info["MediaSources"][0]["HasSegments"], true);
}

async fn set_options(h: &TestHarness, token: &str, lib: &LibraryRow, options: Value) -> (StatusCode, Value) {
    h.json_req(
        Method::POST,
        "/Library/VirtualFolders/LibraryOptions",
        Some(token),
        Some(json!({ "Id": lib.id, "LibraryOptions": options })),
    )
    .await
}

#[tokio::test]
async fn imported_segments_can_be_turned_off_per_library() {
    let h = TestHarness::new("segments_imported").await;
    let (token, _) = h.complete_setup_and_login().await;
    let (lib, _) = episode(&h, E03, &[]).await;
    let uri = format!("/MediaSegments/{E03}");
    let available = "/Libraries/AvailableOptions?LibraryContentType=tvshows";
    let (_, options) = h.json_req(Method::GET, available, Some(&token), None).await;
    assert_eq!(options["MediaSegmentProviders"], json!([{ "Name": "Chapter Names", "DefaultEnabled": true }]));

    let intro = jf_db::MediaSegmentDto {
        id: "1".repeat(32),
        item_id: E03.into(),
        segment_type: "Intro".into(),
        start_ticks: 10 * TICKS,
        end_ticks: 40 * TICKS,
    };
    let row = jf_db::MediaSegmentRow { segment: intro, provider_id: "import:abc".into() };
    h.state.db.replace_imported_segments(&[E03.to_string()], &[row]).await.unwrap();
    assert_eq!(types(&segments(&h, &token, &uri).await), ["Intro"]);
    let (_, options) = h.json_req(Method::GET, available, Some(&token), None).await;
    assert_eq!(options["MediaSegmentProviders"][1]["Name"], "Jellyfin Import", "{options}");

    let (st, _) = set_options(&h, &token, &lib, json!({ "DisabledMediaSegmentProviders": ["Jellyfin Import"] })).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(segments(&h, &token, &uri).await.is_empty(), "imported segments turned off");
}

#[tokio::test]
async fn chapter_provider_can_be_turned_off_and_its_patterns_edited() {
    let h = TestHarness::new("segments_options").await;
    let (token, _) = h.complete_setup_and_login().await;
    let (lib, _) = episode(&h, E01, &NAMED).await;
    let uri = format!("/MediaSegments/{E01}");

    // The folder list shows the patterns in use.
    let (_, folders) = h.json_req(Method::GET, "/Library/VirtualFolders", Some(&token), None).await;
    let opts = &folders[0]["LibraryOptions"];
    assert!(opts["ChapterSegmentPatterns"]["Intro"].as_str().unwrap().contains("intro"));
    assert_eq!(opts["DisabledMediaSegmentProviders"], json!([]));

    let (st, _) = set_options(&h, &token, &lib, json!({ "DisabledMediaSegmentProviders": ["Chapter Names"] })).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(segments(&h, &token, &uri).await.is_empty(), "no chapter segments when turned off");

    // A save without the list (as clients that do not know it send) keeps it.
    let (st, _) = set_options(&h, &token, &lib, json!({ "DisabledMetadataFetchers": [] })).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(segments(&h, &token, &uri).await.is_empty(), "still turned off");

    let patterns = json!({ "Intro": "^episode$", "Outro": "", "Recap": "", "Preview": "", "Commercial": "" });
    let body = json!({ "ChapterSegmentPatterns": patterns, "DisabledMediaSegmentProviders": [] });
    let (st, _) = set_options(&h, &token, &lib, body).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let segs = segments(&h, &token, &uri).await;
    assert_eq!(types(&segs), ["Intro"]);
    assert_eq!(segs[0]["StartTicks"], 50 * TICKS);

    // Saving without the patterns (as upstream clients do) keeps them; the provider lists stay.
    let (st, _) = set_options(&h, &token, &lib, json!({ "DisabledMetadataFetchers": ["TVMaze"] })).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(types(&segments(&h, &token, &uri).await), ["Intro"]);
    let (_, folders) = h.json_req(Method::GET, "/Library/VirtualFolders", Some(&token), None).await;
    assert_eq!(folders[0]["LibraryOptions"]["DisabledMetadataFetchers"], json!(["TVMaze"]));

    // Upstream's library editor lists the segment providers it can turn off.
    let (st, available) = h.json_req(Method::GET, "/Libraries/AvailableOptions?LibraryContentType=tvshows", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(available["MediaSegmentProviders"], json!([{ "Name": "Chapter Names", "DefaultEnabled": true }]));

    // A pattern that is not a regular expression is refused and changes nothing.
    let bad = json!({ "ChapterSegmentPatterns": { "Intro": "(unclosed" } });
    let (st, body) = set_options(&h, &token, &lib, bad).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(types(&segments(&h, &token, &uri).await), ["Intro"]);
}
