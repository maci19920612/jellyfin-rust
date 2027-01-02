//! Typed trickplay settings: the server's `TrickplayOptions` in `/System/Configuration`, the
//! three trickplay switches of a library's options, and the move of values saved in the old
//! `AdminConfig` blob into both.

use crate::common::test_plugin::login_as_viewer;
use crate::common::TestHarness;
use http::{Method, StatusCode};
use serde_json::{json, Value};

async fn configuration(h: &TestHarness, token: &str) -> Value {
    let (st, cfg) = h.json_req(Method::GET, "/System/Configuration", Some(token), None).await;
    assert_eq!(st, StatusCode::OK);
    cfg
}

async fn library_options(h: &TestHarness, token: &str, name: &str) -> Value {
    let (st, list) = h.json_req(Method::GET, "/Library/VirtualFolders", Some(token), None).await;
    assert_eq!(st, StatusCode::OK);
    list.as_array().unwrap().iter().find(|l| l["Name"] == name).unwrap()["LibraryOptions"].clone()
}

#[tokio::test]
async fn trickplay_options_have_upstream_defaults() {
    let h = TestHarness::new("tp_defaults").await;
    let (token, _) = h.complete_setup_and_login().await;
    let opts = &configuration(&h, &token).await["TrickplayOptions"];
    assert_eq!(
        *opts,
        json!({
            "EnableHwAcceleration": false,
            "EnableHwEncoding": false,
            "EnableKeyFrameOnlyExtraction": false,
            "ScanBehavior": "NonBlocking",
            "ProcessPriority": "BelowNormal",
            "Interval": 10000,
            "WidthResolutions": [320],
            "TileWidth": 10,
            "TileHeight": 10,
            "Qscale": 4,
            "JpegQuality": 90,
            "ProcessThreads": 1
        })
    );
}

#[tokio::test]
async fn trickplay_options_round_trip_and_are_validated() {
    let h = TestHarness::new("tp_roundtrip").await;
    let (token, _) = h.complete_setup_and_login().await;
    let mut opts = configuration(&h, &token).await["TrickplayOptions"].clone();
    opts["Interval"] = json!(5000);
    opts["WidthResolutions"] = json!([480, 320, 480]);
    opts["TileWidth"] = json!(6);
    opts["ScanBehavior"] = json!("Blocking");
    opts["ProcessPriority"] = json!("Idle");
    opts["EnableKeyFrameOnlyExtraction"] = json!(true);
    let (st, _) = h
        .json_req(Method::POST, "/System/Configuration", Some(&token), Some(json!({ "TrickplayOptions": opts })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let saved = configuration(&h, &token).await["TrickplayOptions"].clone();
    assert_eq!(saved["Interval"], 5000);
    // Sorted and without duplicates.
    assert_eq!(saved["WidthResolutions"], json!([320, 480]));
    assert_eq!(saved["TileWidth"], 6);
    assert_eq!(saved["ScanBehavior"], "Blocking");
    assert_eq!(saved["ProcessPriority"], "Idle");
    assert_eq!(saved["EnableKeyFrameOnlyExtraction"], true);

    for (field, bad) in [
        ("Interval", json!(999)),
        ("WidthResolutions", json!([321])),
        ("WidthResolutions", json!([])),
        ("WidthResolutions", json!([4000])),
        ("TileWidth", json!(0)),
        ("TileHeight", json!(21)),
        ("JpegQuality", json!(0)),
        ("JpegQuality", json!(101)),
        ("Qscale", json!(1)),
        ("ProcessThreads", json!(1000)),
        ("ScanBehavior", json!("Sometimes")),
    ] {
        let mut invalid = saved.clone();
        invalid[field] = bad.clone();
        let body = json!({ "ServerName": "Renamed", "TrickplayOptions": invalid });
        let (st, _) = h.json_req(Method::POST, "/System/Configuration", Some(&token), Some(body)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{field} = {bad}");
    }
    // A refused body changes nothing, not even its valid parts.
    let cfg = configuration(&h, &token).await;
    assert_eq!(cfg["TrickplayOptions"], saved);
    assert_ne!(cfg["ServerName"], "Renamed");

    // A huge sheet is refused: 1920 px frames in a 10x10 grid.
    let mut huge = saved.clone();
    huge["WidthResolutions"] = json!([1920]);
    huge["TileWidth"] = json!(10);
    huge["TileHeight"] = json!(10);
    let (st, _) = h
        .json_req(Method::POST, "/System/Configuration", Some(&token), Some(json!({ "TrickplayOptions": huge })))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let viewer = login_as_viewer(&h, &token).await;
    let (st, _) = h
        .json_req(Method::POST, "/System/Configuration", Some(&viewer), Some(json!({ "TrickplayOptions": saved })))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn library_trickplay_switches_are_kept_and_merged() {
    let h = TestHarness::new("tp_libopts").await;
    let (token, _) = h.complete_setup_and_login().await;
    let lib = h.state.db.create_library("Shows", "tvshows", &[]).await.unwrap();

    let before = library_options(&h, &token, "Shows").await;
    assert_eq!(before["EnableTrickplayImageExtraction"], false);
    assert_eq!(before["ExtractTrickplayImagesDuringLibraryScan"], false);
    assert_eq!(before["SaveTrickplayWithMedia"], false);

    let body = json!({ "Id": lib.id, "LibraryOptions": {
        "EnableTrickplayImageExtraction": true,
        "ExtractTrickplayImagesDuringLibraryScan": true,
        "SaveTrickplayWithMedia": false
    }});
    let (st, _) = h
        .json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&token), Some(body))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let after = library_options(&h, &token, "Shows").await;
    assert_eq!(after["EnableTrickplayImageExtraction"], true);
    assert_eq!(after["ExtractTrickplayImagesDuringLibraryScan"], true);

    // Saving only the provider lists, as the web client's provider editor does, keeps them.
    let body = json!({ "Id": lib.id, "LibraryOptions": {
        "MetadataFetcherOrder": ["TVMaze", "TheMovieDb"],
        "DisabledMetadataFetchers": [],
        "ImageFetcherOrder": [],
        "DisabledImageFetchers": []
    }});
    let (st, _) = h
        .json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&token), Some(body))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let merged = library_options(&h, &token, "Shows").await;
    assert_eq!(merged["EnableTrickplayImageExtraction"], true);
    assert_eq!(merged["ExtractTrickplayImagesDuringLibraryScan"], true);
    assert_eq!(merged["MetadataFetcherOrder"][0], "TVMaze");

    // A library created with the options keeps them.
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Library/VirtualFolders?name=Films&collectionType=movies",
            Some(&token),
            Some(json!({ "LibraryOptions": { "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true } })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let films = library_options(&h, &token, "Films").await;
    assert_eq!(films["EnableTrickplayImageExtraction"], true);
    assert_eq!(films["SaveTrickplayWithMedia"], true);
    assert_eq!(films["ExtractTrickplayImagesDuringLibraryScan"], false);
}

#[tokio::test]
async fn admin_config_trickplay_values_move_into_typed_settings_once() {
    let h = TestHarness::new("tp_migrate").await;
    let (token, _) = h.complete_setup_and_login().await;
    let db = &h.state.db;
    db.create_library("Movies", "movies", &[]).await.unwrap();
    db.create_library("Shows", "tvshows", &[]).await.unwrap();
    let blob = json!({
        "min_resume_pct": 7,
        "trickplay_hw_decoding": true,
        "trickplay_hw_mjpeg": false,
        "trickplay_keyframes_only": true,
        "trickplay_scan_behavior": "Blocking - waits for generation before completing scan",
        "trickplay_process_priority": "Idle",
        "trickplay_image_interval": 5000,
        "trickplay_width_resolutions": "320, 480,abc",
        "trickplay_tile_width": 8,
        "trickplay_tile_height": 99,
        "trickplay_jpeg_quality": 80,
        "trickplay_qscale": 6,
        "trickplay_threads": 2,
        "library_settings": {
            "movies": { "enabled": true, "enable_trickplay": true, "extract_trickplay_during_scan": true, "save_trickplay_next_to_media": true },
            "Shows": { "enabled": false, "enable_trickplay": false }
        }
    });
    db.set_config("admin_config_json", &blob.to_string()).await.unwrap();

    jf_api::trickplay::settings::migrate_admin_config(db).await.unwrap();

    let cfg = configuration(&h, &token).await;
    let opts = &cfg["TrickplayOptions"];
    assert_eq!(opts["EnableHwAcceleration"], true);
    assert_eq!(opts["EnableKeyFrameOnlyExtraction"], true);
    assert_eq!(opts["ScanBehavior"], "Blocking");
    assert_eq!(opts["ProcessPriority"], "Idle");
    assert_eq!(opts["Interval"], 5000);
    assert_eq!(opts["WidthResolutions"], json!([320, 480]));
    assert_eq!(opts["TileWidth"], 8);
    // Out of range: the default instead.
    assert_eq!(opts["TileHeight"], 10);
    assert_eq!(opts["JpegQuality"], 80);
    assert_eq!(opts["Qscale"], 6);
    assert_eq!(opts["ProcessThreads"], 2);

    // The blob keeps everything but the trickplay values.
    let admin = &cfg["AdminConfig"];
    assert_eq!(admin["min_resume_pct"], 7);
    assert!(admin.get("trickplay_image_interval").is_none(), "{admin}");
    assert!(admin["library_settings"]["movies"].get("enable_trickplay").is_none(), "{admin}");
    assert_eq!(admin["library_settings"]["Shows"]["enabled"], false);

    // Libraries are matched by name, ignoring case.
    let movies = library_options(&h, &token, "Movies").await;
    assert_eq!(movies["EnableTrickplayImageExtraction"], true);
    assert_eq!(movies["ExtractTrickplayImagesDuringLibraryScan"], true);
    assert_eq!(movies["SaveTrickplayWithMedia"], true);
    let shows = library_options(&h, &token, "Shows").await;
    assert_eq!(shows["EnableTrickplayImageExtraction"], false);

    // Later starts change nothing: a value set since stays.
    let mut changed = opts.clone();
    changed["Interval"] = json!(20000);
    let (st, _) = h
        .json_req(Method::POST, "/System/Configuration", Some(&token), Some(json!({ "TrickplayOptions": changed })))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    jf_api::trickplay::settings::migrate_admin_config(db).await.unwrap();
    assert_eq!(configuration(&h, &token).await["TrickplayOptions"]["Interval"], 20000);
}

#[tokio::test]
async fn fresh_server_migration_stores_defaults() {
    let h = TestHarness::new("tp_migrate_fresh").await;
    let (token, _) = h.complete_setup_and_login().await;
    jf_api::trickplay::settings::migrate_admin_config(&h.state.db).await.unwrap();
    let cfg = configuration(&h, &token).await;
    assert_eq!(cfg["TrickplayOptions"]["Interval"], 10000);
    assert!(h.state.db.get_config("trickplay_options").await.unwrap().is_some());
}

#[tokio::test]
async fn a_migration_interrupted_after_storing_the_settings_strips_the_blob_later() {
    let h = TestHarness::new("tp_migrate_interrupted").await;
    let (token, _) = h.complete_setup_and_login().await;
    let db = &h.state.db;
    // As a start that stopped after storing the typed settings: the blob still has its values.
    let stored = jf_api::trickplay::TrickplayOptions { interval: 5000, ..Default::default() };
    jf_api::trickplay::settings::save(db, &stored).await.unwrap();
    let blob = json!({ "min_resume_pct": 7, "trickplay_image_interval": 5000, "trickplay_tile_width": 8 });
    db.set_config("admin_config_json", &blob.to_string()).await.unwrap();

    assert!(!jf_api::trickplay::settings::migrate_admin_config(db).await.unwrap());
    let cfg = configuration(&h, &token).await;
    assert_eq!(cfg["TrickplayOptions"]["Interval"], 5000);
    let admin = &cfg["AdminConfig"];
    assert_eq!(admin["min_resume_pct"], 7);
    assert!(admin.get("trickplay_image_interval").is_none() && admin.get("trickplay_tile_width").is_none(), "{admin}");
}

#[tokio::test]
async fn library_trickplay_switches_and_segment_options_keep_each_other() {
    let h = TestHarness::new("tp_libopts_segments").await;
    let (token, _) = h.complete_setup_and_login().await;
    let lib = h.state.db.create_library("Shows", "tvshows", &[]).await.unwrap();
    let save = |options: Value| {
        let body = json!({ "Id": lib.id, "LibraryOptions": options });
        let h = &h;
        let token = &token;
        async move { h.json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(token), Some(body)).await.0 }
    };

    let switches = json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true });
    assert_eq!(save(switches).await, StatusCode::NO_CONTENT);
    let patterns = json!({ "Intro": "^opening$", "Outro": "", "Recap": "", "Preview": "", "Commercial": "" });
    let segments = json!({ "DisabledMediaSegmentProviders": ["Chapter Names"], "ChapterSegmentPatterns": patterns });
    assert_eq!(save(segments).await, StatusCode::NO_CONTENT);

    // Saving the segment options kept the switches.
    let opts = library_options(&h, &token, "Shows").await;
    assert_eq!(opts["EnableTrickplayImageExtraction"], true, "{opts}");
    assert_eq!(opts["SaveTrickplayWithMedia"], true, "{opts}");

    // Saving only the three switches, as the web client's trickplay settings do, keeps the
    // segment options.
    let switches = json!({
        "EnableTrickplayImageExtraction": true,
        "ExtractTrickplayImagesDuringLibraryScan": true,
        "SaveTrickplayWithMedia": true
    });
    assert_eq!(save(switches).await, StatusCode::NO_CONTENT);
    let opts = library_options(&h, &token, "Shows").await;
    assert_eq!(opts["ExtractTrickplayImagesDuringLibraryScan"], true, "{opts}");
    assert_eq!(opts["EnableTrickplayImageExtraction"], true, "{opts}");
    assert_eq!(opts["DisabledMediaSegmentProviders"], json!(["Chapter Names"]), "{opts}");
    assert_eq!(opts["ChapterSegmentPatterns"]["Intro"], "^opening$", "{opts}");
}
