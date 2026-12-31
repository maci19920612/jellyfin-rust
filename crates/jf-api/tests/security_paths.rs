//! Media paths are checked against the media dir again when a file is opened, not only when
//! its library is added.
#![cfg(unix)]

mod common;

use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use http::{Method, Request, StatusCode};
use jf_api::build_router;
use jf_media::TranscodeLimits;
use serde_json::json;

use common::{mk_item_row, write_test_bmp, ScratchDir, TestHarness};

fn get(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header("X-Emby-Token", token)
        .body(Body::empty())
        .unwrap()
}

async fn add_library(h: &TestHarness, token: &str, name: &str, path: &Path) {
    let body = json!({ "LibraryOptions": { "PathInfos": [{ "Path": path.to_string_lossy() }] } });
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!(
                "/Library/VirtualFolders?name={name}&collectionType=tvshows&refreshLibrary=false"
            ),
            Some(token),
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

async fn add_episode(h: &TestHarness, lib_id: &str, id: &str, file: &Path, image: &Path) {
    let mut item = mk_item_row(id, lib_id, "Episode", id);
    item.path = Some(file.to_string_lossy().to_string());
    h.state.db.upsert_item(&item).await.unwrap();
    h.state
        .db
        .upsert_item_image(id, "Primary", &image.to_string_lossy())
        .await
        .unwrap();
}

#[tokio::test]
async fn stream_refuses_symlink_escape() {
    let scratch = ScratchDir::new("paths_escape");
    let media = scratch.path().join("media");
    let season = media.join("Shows").join("Show").join("Season 01");
    std::fs::create_dir_all(&season).unwrap();
    let episode = season.join("Show S01E01.mkv");
    std::fs::write(&episode, b"episode bytes").unwrap();
    // Decodable, so a thumbnail extraction that got to it would succeed.
    let outside = scratch.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let secret = outside.join("secret.bmp");
    write_test_bmp(&secret, 64, 64);

    let mut h = TestHarness::new_with_media("paths_escape", media.clone()).await;
    // No transcode slots: a transcode that got as far as starting its job answers 503.
    h.state = h.state.clone().with_transcode_limits(TranscodeLimits {
        per_user: 0,
        global: 0,
        remux_per_user: 0,
        remux_global: 0,
        slot_wait: Duration::ZERO,
        ..Default::default()
    });
    h.app = build_router(h.state.clone());
    let (tok, _) = h.complete_setup_and_login().await;
    add_library(&h, &tok, "Shows", &media.join("Shows")).await;
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();

    let canonical = std::fs::canonicalize(&episode).unwrap();
    let mut item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .expect("the episode is stored at its canonical path");
    item.media_streams_json = json!([{
        "Type": "Subtitle", "Codec": "subrip", "Index": 0,
        "IsDefault": false, "IsForced": false, "IsExternal": false
    }])
    .to_string();
    h.state.db.upsert_item(&item).await.unwrap();
    let id = item.id;

    let (st, _, body) = h.send(get(&format!("/Videos/{id}/stream"), &tok)).await;
    assert_eq!(
        (st, body.as_slice()),
        (StatusCode::OK, &b"episode bytes"[..])
    );

    // Someone who can write to the media dir swaps the file for a symlink out of it.
    std::fs::remove_file(&episode).unwrap();
    std::os::unix::fs::symlink(&secret, &episode).unwrap();

    let mut got = Vec::new();
    for uri in [
        format!("/Videos/{id}/stream"),
        format!("/Videos/{id}/stream.mkv"),
        format!("/Videos/{id}/transcode.mp4"),
        format!("/Videos/{id}/hls/0123456789abcdef0123456789abcdef/main.m3u8"),
        format!("/Videos/{id}/{id}/Subtitles/0/Stream.vtt"),
        format!("/Items/{id}/Images/Primary"),
    ] {
        let (st, _, _) = h.send(get(&uri, &tok)).await;
        got.push((uri, st));
    }
    assert!(
        got.iter().all(|(_, st)| *st == StatusCode::NOT_FOUND),
        "{got:#?}"
    );
    let thumb = h.tmp_dir.join("thumbs").join(format!("{id}.jpg"));
    assert!(
        !thumb.exists(),
        "a thumbnail was made from the file outside the media dir"
    );
}

#[tokio::test]
async fn validate_stores_canonical_path_for_missing_dir() {
    let scratch = ScratchDir::new("paths_validate");
    let media = std::fs::canonicalize(scratch.path()).unwrap().join("media");
    std::fs::create_dir_all(media.join("shows")).unwrap();
    std::os::unix::fs::symlink(media.join("shows"), media.join("shortcut")).unwrap();
    let h = TestHarness::new_with_media("paths_validate", media.clone()).await;
    let (tok, _) = h.complete_setup_and_login().await;

    // A library can be added before its folder exists, here below a symlinked folder.
    add_library(&h, &tok, "New", &media.join("shortcut").join("Drama")).await;

    let lib = h
        .state
        .db
        .get_library_by_name("New")
        .await
        .unwrap()
        .unwrap();
    let expected = media.join("shows").join("Drama");
    assert_eq!(lib.paths(), vec![expected.to_string_lossy().to_string()]);

    // The same when the media dir itself was given by a path through a symlink.
    let link = scratch.path().join("media-link");
    std::os::unix::fs::symlink(&media, &link).unwrap();
    let via_link = h.state.clone().with_media_dir(link.clone());
    let missing = link.join("shortcut").join("Drama");
    let stored = via_link
        .validate_path_in_media_dir(&missing.to_string_lossy())
        .unwrap();
    assert_eq!(stored, expected);
}

#[tokio::test]
async fn media_paths_never_reach_the_data_dir() {
    // The media dir holds the data dir, as with the default config and a checkout under $HOME.
    let h = TestHarness::new_with_media("paths_data_dir", std::env::temp_dir()).await;
    let (tok, _) = h.complete_setup_and_login().await;
    // Stands in for the database file: the harness keeps its database in memory.
    let database = h.tmp_dir.join("jellyfin.db");
    std::fs::write(&database, b"database bytes").unwrap();

    let scratch = ScratchDir::new("paths_data_dir");
    let shows = scratch.path().join("shows");
    std::fs::create_dir_all(&shows).unwrap();
    let lib = h
        .state
        .db
        .create_library("Shows", "tvshows", &[shows.to_string_lossy().to_string()])
        .await
        .unwrap();

    // An episode with a poster the server downloaded into its data dir.
    std::fs::write(shows.join("good.mkv"), b"episode bytes").unwrap();
    let poster = h.tmp_dir.join("posters").join("good1.jpg");
    std::fs::create_dir_all(poster.parent().unwrap()).unwrap();
    std::fs::write(&poster, b"poster bytes").unwrap();
    add_episode(&h, &lib.id, "good1", &shows.join("good.mkv"), &poster).await;
    // An episode whose file, lyrics and artwork are symlinks to the database.
    for name in ["leak.mkv", "leak.lrc", "leak.jpg"] {
        std::os::unix::fs::symlink(&database, shows.join(name)).unwrap();
    }
    add_episode(&h, &lib.id, "leak1", &shows.join("leak.mkv"), &shows.join("leak.jpg")).await;

    for (uri, want) in [
        ("/Videos/good1/stream", &b"episode bytes"[..]),
        ("/Items/good1/Images/Primary", &b"poster bytes"[..]),
    ] {
        let (st, _, body) = h.send(get(uri, &tok)).await;
        assert_eq!((st, body.as_slice()), (StatusCode::OK, want), "{uri}");
    }
    let mut got = Vec::new();
    for uri in [
        "/Videos/leak1/stream",
        "/Videos/leak1/stream.mkv",
        "/Audio/leak1/stream",
        "/Audio/leak1/Lyrics",
        "/Items/leak1/Images/Primary",
    ] {
        let (st, _, _) = h.send(get(uri, &tok)).await;
        got.push((uri, st));
    }
    assert!(
        got.iter().all(|(_, st)| *st == StatusCode::NOT_FOUND),
        "{got:#?}"
    );
}

#[tokio::test]
async fn media_dir_inside_data_dir_still_streams() {
    let mut h = TestHarness::new("paths_media_in_data").await;
    let media = h.tmp_dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    h.state = h.state.clone().with_media_dir(media.clone());
    h.app = build_router(h.state.clone());
    let (tok, _) = h.complete_setup_and_login().await;
    // Stands in for the database file: the harness keeps its database in memory.
    let database = h.tmp_dir.join("jellyfin.db");
    std::fs::write(&database, b"database bytes").unwrap();

    let lib = h
        .state
        .db
        .create_library("Shows", "tvshows", &[media.to_string_lossy().to_string()])
        .await
        .unwrap();
    std::fs::write(media.join("good.mkv"), b"episode bytes").unwrap();
    std::os::unix::fs::symlink(&database, media.join("leak.mkv")).unwrap();
    let poster = media.join("poster.jpg");
    std::fs::write(&poster, b"poster bytes").unwrap();
    add_episode(&h, &lib.id, "good1", &media.join("good.mkv"), &poster).await;
    add_episode(&h, &lib.id, "leak1", &media.join("leak.mkv"), &poster).await;

    let (st, _, body) = h.send(get("/Videos/good1/stream", &tok)).await;
    assert_eq!(
        (st, body.as_slice()),
        (StatusCode::OK, &b"episode bytes"[..])
    );
    let (st, _, _) = h.send(get("/Videos/leak1/stream", &tok)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
