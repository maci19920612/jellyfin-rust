//! Per-library metadata and image provider order.

use crate::common::test_plugin::{install, login_as_viewer};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use serde_json::{json, Value};

fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v["Name"].as_str().unwrap().to_owned()))
        .collect()
}

async fn library(h: &TestHarness, token: &str, name: &str) -> Value {
    let (st, list) = h.json_req(Method::GET, "/Library/VirtualFolders", Some(token), None).await;
    assert_eq!(st, StatusCode::OK);
    list.as_array().unwrap().iter().find(|l| l["Name"] == name).cloned().unwrap()
}

#[tokio::test]
async fn library_options_round_trip() {
    let h = TestHarness::new("libopts").await;
    let (token, _) = h.complete_setup_and_login().await;
    let lib = h.state.db.create_library("Shows", "tvshows", &[]).await.unwrap();

    let before = library(&h, &token, "Shows").await;
    assert_eq!(names(&before["LibraryOptions"]["MetadataFetcherOrder"]), ["TheMovieDb", "TVMaze"]);
    assert!(before["LibraryOptions"]["DisabledMetadataFetchers"].as_array().unwrap().is_empty());

    let body = json!({ "Id": lib.id, "LibraryOptions": {
        "MetadataFetcherOrder": ["TVMaze", "TheMovieDb"],
        "DisabledMetadataFetchers": ["TheMovieDb"],
        "ImageFetcherOrder": ["Screen Grabber", "TheMovieDb"],
        "DisabledImageFetchers": []
    }});
    let (st, _) = h
        .json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&token), Some(body.clone()))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let after = library(&h, &token, "Shows").await;
    let opts = &after["LibraryOptions"];
    assert_eq!(names(&opts["MetadataFetcherOrder"]), ["TVMaze", "TheMovieDb"]);
    assert_eq!(names(&opts["DisabledMetadataFetchers"]), ["TheMovieDb"]);
    // Providers the stored order leaves out are appended in their default order.
    assert_eq!(
        names(&opts["ImageFetcherOrder"]),
        ["Screen Grabber", "TheMovieDb", "TVMaze", "Embedded Image Extractor"]
    );

    let viewer = login_as_viewer(&h, &token).await;
    let (st, _) = h
        .json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&viewer), Some(body))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Library/VirtualFolders/LibraryOptions",
            Some(&token),
            Some(json!({ "Id": "00000000000000000000000000000000", "LibraryOptions": {} })),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn available_options_list_active_plugins() {
    let h = TestHarness::new("libopts_plugins").await;
    let (token, _) = h.complete_setup_and_login().await;
    install(&h, false, json!({})).await;
    h.state.plugins.start(crate::common::test_plugin::ID).await.unwrap();

    let (st, tv) = h
        .json_req(Method::GET, "/Libraries/AvailableOptions?LibraryContentType=tvshows", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(names(&tv["MetadataFetchers"]), ["Test provider", "TheMovieDb", "TVMaze"]);
    assert_eq!(tv["MetadataFetchers"][0]["DefaultEnabled"], true);
    assert_eq!(names(&tv["ImageFetchers"])[0], "Test provider");

    let (_, movies) = h
        .json_req(Method::GET, "/Libraries/AvailableOptions?LibraryContentType=movies", Some(&token), None)
        .await;
    assert_eq!(names(&movies["MetadataFetchers"]), ["TheMovieDb", "Test provider"]);

    // A library saved before the plugin existed gets it appended.
    let lib = h.state.db.create_library("Shows", "tvshows", &[]).await.unwrap();
    h.state.db.set_library_options(&lib.id, r#"{"MetadataFetcherOrder":["TVMaze","TheMovieDb"]}"#).await.unwrap();
    let shows = library(&h, &token, "Shows").await;
    assert_eq!(
        names(&shows["LibraryOptions"]["MetadataFetcherOrder"]),
        ["TVMaze", "TheMovieDb", "Test provider"]
    );
    h.state.plugins.shutdown_all().await;
}
