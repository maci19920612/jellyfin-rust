//! Listing providers' images for an item and downloading the one an admin picks.
//! Libraries disable TheMovieDb and TVMaze, so nothing reaches the network.

use std::sync::Arc;

use crate::common::test_plugin::{item_of, login_as_viewer, tv_library, OFFLINE};
use crate::common::TestHarness;
use futures::future::BoxFuture;
use http::{Method, StatusCode};
use jf_api::error::ApiError;
use jf_api::net::ImageFetcher;
use serde_json::json;

const OFFERED: &str = "https://images.example.invalid/poster.jpg";

/// The smallest JPEG header the tests need: the server stores the bytes as they come.
const JPEG: [u8; 12] = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0xFF, 0xD9];

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

struct Stub;

impl ImageFetcher for Stub {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, ApiError>> {
        Box::pin(async move {
            assert_eq!(url, OFFERED, "only offered URLs are fetched");
            Ok(JPEG.to_vec())
        })
    }
}

#[tokio::test]
async fn remote_images_lists_plugin_images() {
    let h = TestHarness::new("remote_images_list").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;

    let (st, providers) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages/Providers", series.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(providers[0]["Name"], "Test provider");
    assert!(providers[0]["SupportedImages"].as_array().unwrap().contains(&json!("Primary")));
    assert_eq!(providers.as_array().unwrap().len(), 1, "TheMovieDb and TVMaze are disabled");

    let (st, list) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", series.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["TotalRecordCount"], 1);
    assert_eq!(list["Providers"], json!(["Test provider"]));
    assert_eq!(list["Images"][0]["ProviderName"], "Test provider");
    assert_eq!(list["Images"][0]["Url"], OFFERED);
    assert_eq!(list["Images"][0]["Type"], "Primary");
    let (_, backdrops) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages?Type=Backdrop", series.id), Some(&token), None).await;
    assert_eq!(backdrops["TotalRecordCount"], 0);
    let (_, other) =
        h.json_req(Method::GET, &format!("/Items/{}/RemoteImages?ProviderName=TheMovieDb", series.id), Some(&token), None).await;
    assert_eq!(other["TotalRecordCount"], 0);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn download_rejects_urls_not_offered() {
    let mut h = TestHarness::new("remote_images_reject").await;
    h.state = h.state.clone().with_image_fetcher(Arc::new(Stub));
    h.app = jf_api::build_router(h.state.clone());
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let uri = |url: &str| format!("/Items/{}/RemoteImages/Download?Type=Primary&ImageUrl={}", series.id, enc(url));
    // Nothing listed yet.
    let (st, _) = h.json_req(Method::POST, &uri(OFFERED), Some(&token), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", series.id), Some(&token), None).await;
    let (st, _) = h.json_req(Method::POST, &uri("https://images.example.invalid/other.jpg"), Some(&token), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let viewer = login_as_viewer(&h, &token).await;
    let (st, _) = h.json_req(Method::POST, &uri(OFFERED), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", series.id), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn download_stores_the_image() {
    let mut h = TestHarness::new("remote_images_store").await;
    h.state = h.state.clone().with_image_fetcher(Arc::new(Stub));
    h.app = jf_api::build_router(h.state.clone());
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", series.id), Some(&token), None).await;
    let uri = format!("/Items/{}/RemoteImages/Download?Type=Primary&ImageUrl={}", series.id, enc(OFFERED));
    let (st, _) = h.json_req(Method::POST, &uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let image = h.state.db.get_item_image(&series.id, "Primary").await.unwrap().expect("stored");
    assert_eq!(std::fs::read(&image.path).unwrap(), JPEG);
    let (_, dto) = h.json_req(Method::GET, &format!("/Items/{}", series.id), Some(&token), None).await;
    assert!(dto["ImageTags"]["Primary"].as_str().is_some());
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn image_proxy_serves_only_offered_urls() {
    let mut h = TestHarness::new("remote_images_proxy").await;
    h.state = h.state.clone().with_image_fetcher(Arc::new(Stub));
    h.app = jf_api::build_router(h.state.clone());
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    let get = |url: &str, token: &str| {
        http::Request::builder()
            .uri(format!("/Items/RemoteSearch/Image?imageUrl={}&api_key={token}", enc(url)))
            .body(axum::body::Body::empty())
            .unwrap()
    };
    let (st, _, _) = h.send(get(OFFERED, &token)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "not offered yet");
    h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", series.id), Some(&token), None).await;
    let (st, headers, bytes) = h.send(get(OFFERED, &token)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers.get("content-type").unwrap(), "image/jpeg");
    assert_eq!(bytes, JPEG);
    let viewer = login_as_viewer(&h, &token).await;
    let (st, _, _) = h.send(get(OFFERED, &viewer)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // The web client loads previews with its image token, not its session token.
    let with_image_token = |session: &str| {
        let session = session.to_owned();
        let h = &h;
        async move {
            let (st, body) = h.json_req(Method::POST, "/Auth/ImageToken", Some(&session), None).await;
            assert_eq!(st, StatusCode::OK);
            let image_token = body["StreamToken"].as_str().expect("StreamToken").to_owned();
            let req = http::Request::builder()
                .uri(format!("/Items/RemoteSearch/Image?imageUrl={}&stream_token={image_token}", enc(OFFERED)))
                .body(axum::body::Body::empty())
                .unwrap();
            h.send(req).await
        }
    };
    let (st, _, bytes) = with_image_token(&token).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bytes, JPEG);
    let (st, _, _) = with_image_token(&viewer).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn person_photo_can_be_picked() {
    let mut h = TestHarness::new("remote_images_person").await;
    h.state = h.state.clone().with_image_fetcher(Arc::new(Stub));
    h.app = jf_api::build_router(h.state.clone());
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "people": [{ "name": "Ada Example", "type": "Actor" }] }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    crate::common::test_plugin::refresh(&h, &token, &series.id).await;
    let ada = h.state.db.get_person_by_name("Ada Example").await.unwrap().unwrap();

    let (st, providers) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages/Providers", ada.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(providers, json!([{ "Name": "Test provider", "SupportedImages": ["Primary"] }]));
    let (st, list) = h.json_req(Method::GET, &format!("/Items/{}/RemoteImages", ada.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["Images"][0]["Url"], OFFERED);
    let uri = format!("/Items/{}/RemoteImages/Download?Type=Primary&ImageUrl={}", ada.id, enc(OFFERED));
    let (st, _) = h.json_req(Method::POST, &uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let ada = h.state.db.get_person(&ada.id).await.unwrap().unwrap();
    assert_eq!(std::fs::read(ada.primary_image_path.unwrap()).unwrap(), JPEG);
    let (st, _) = h.json_req(Method::POST, &uri.replace("Type=Primary", "Type=Backdrop"), Some(&token), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "people have a photo only");
    h.state.plugins.shutdown_all().await;
}
