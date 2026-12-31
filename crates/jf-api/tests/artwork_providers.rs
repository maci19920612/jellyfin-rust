//! Showing an item's poster may ask TheMovieDb or TVMaze for artwork, but only for libraries
//! that use them. Every outbound HTTP(S) request goes through a proxy that this test runs and
//! that records the connections without forwarding them, so nothing reaches the network.

mod common;

use std::sync::{Arc, Mutex};

use common::test_plugin::{item_of, tv_library, OFFLINE};
use common::TestHarness;
use http::{header, Method, Request};
use axum::body::Body;
use serde_json::json;
use tokio::io::AsyncReadExt;

/// A proxy that records the first line of each connection (`CONNECT host:443 …`) and closes it.
async fn recording_proxy() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let first = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_owned();
            log.lock().unwrap().push(first);
        }
    });
    (url, seen)
}

async fn poster(h: &TestHarness, token: &str, id: &str) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/Items/{id}/Images/Primary"))
        .header("X-Emby-Token", token)
        .header(header::ACCEPT, "image/*")
        .body(Body::empty())
        .unwrap();
    h.send(req).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn posters_ask_only_the_providers_the_library_uses() {
    let (proxy, seen) = recording_proxy().await;
    // SAFETY: set before anything in this test process reads the environment or builds an
    // HTTP client; this file holds a single test.
    unsafe {
        for var in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::set_var(var, &proxy);
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
    }
    let h = TestHarness::new("artwork_providers").await;
    let (token, _) = h.complete_setup_and_login().await;

    // TheMovieDb and TVMaze are off for this library: viewing the poster asks neither.
    tv_library(&h, json!({}), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    poster(&h, &token, &series.id).await;
    assert!(seen.lock().unwrap().is_empty(), "asked: {:?}", seen.lock().unwrap());
    let after = h.state.db.get_item_by_id(&series.id).await.unwrap().unwrap();
    assert_eq!(after.people_json, series.people_json, "no cast filled in from a disabled provider");

    // A library that uses them still gets their artwork (this is what the proxy would see).
    let dir = h.tmp_dir.join("movies").join("Control Movie (2001)");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Control Movie (2001).mkv"), b"not really a video").unwrap();
    let root = h.tmp_dir.join("movies").to_string_lossy().to_string();
    let lib = h.state.db.create_library("Movies", "movies", &[root]).await.unwrap();
    jf_library::scan_library(&h.state.db, &lib, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let movie = item_of(&h, "Movie").await;
    poster(&h, &token, &movie.id).await;
    let asked = seen.lock().unwrap().clone();
    assert!(asked.iter().any(|l| l.contains("api.themoviedb.org")), "the enabled provider was asked: {asked:?}");
    h.state.plugins.shutdown_all().await;
}
