//! Episode thumbnails: a frame grabbed from the video becomes the episode's Primary image, listed
//! in `ImageTags`, until artwork replaces it.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{ffmpeg_bin, ScratchDir, TestHarness};
use http::{Method, StatusCode};
use jf_db::LibraryRow;
use serde_json::{json, Value};

/// A 20 s 320x240 clip at `path`.
fn make_video(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let status = Command::new(ffmpeg_bin())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=20:size=320x240:rate=5"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

struct Fixture {
    h: TestHarness,
    token: String,
    media: ScratchDir,
    episode: PathBuf,
    library: LibraryRow,
}

async fn fixture(name: &str, disabled: &[&str]) -> Fixture {
    let media = ScratchDir::new(name);
    let episode = media.path().join("Show/Season 01/Show - S01E01.mkv");
    make_video(&episode);
    let h = TestHarness::new_with_media(name, media.path().to_path_buf()).await;
    let (token, _) = h.complete_setup_and_login().await;
    let library = h
        .state
        .db
        .create_library("Shows", "tvshows", &[media.path().to_string_lossy().into_owned()])
        .await
        .unwrap();
    // Offline: no provider is asked.
    let mut off: Vec<&str> = vec!["TheMovieDb", "TVMaze"];
    off.extend_from_slice(disabled);
    let options = json!({ "DisabledMetadataFetchers": off, "DisabledImageFetchers": off });
    h.state.db.set_library_options(&library.id, &options.to_string()).await.unwrap();
    jf_library::scan_library(&h.state.db, &library, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    Fixture { h, token, media, episode, library }
}

impl Fixture {
    async fn episode_id(&self) -> String {
        self.h.state.db.get_item_by_path(&self.episode.to_string_lossy()).await.unwrap().unwrap().id
    }

    async fn item(&self, id: &str) -> Value {
        let (st, item) = self.h.json_req(Method::GET, &format!("/Items/{id}"), Some(&self.token), None).await;
        assert_eq!(st, StatusCode::OK);
        item
    }
}

#[tokio::test]
async fn an_episode_lists_its_grabbed_frame_as_primary_image() {
    let fx = fixture("grab_episode", &[]).await;
    let id = fx.episode_id().await;
    assert!(fx.item(&id).await["ImageTags"].get("Primary").is_none());

    let made = jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await;
    assert_eq!(made, 1);
    let grab = jf_api::screen_grab::grab_path(&fx.h.state.data_dir, &id);
    assert!(grab.is_file());
    let item = fx.item(&id).await;
    let tag = item["ImageTags"]["Primary"].as_str().expect("a Primary tag").to_string();

    // Served under that tag.
    let (st, headers, body) = fx
        .h
        .send(
            http::Request::builder()
                .uri(format!("/Items/{id}/Images/Primary?tag={tag}"))
                .header("X-Emby-Token", &fx.token)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[http::header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(&body[..2], [0xFF, 0xD8]);

    // Again: nothing more to make.
    assert_eq!(jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await, 0);

    // Local artwork found by a later scan replaces the grab.
    let thumb = fx.episode.with_file_name("Show - S01E01-thumb.jpg");
    std::fs::copy(&grab, &thumb).unwrap();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let primary = fx.h.state.db.get_item_image(&id, "Primary").await.unwrap().unwrap();
    assert_eq!(Path::new(&primary.path), thumb.as_path());
    assert!(!primary.is_screen_grab());
    jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await;
    let primary = fx.h.state.db.get_item_image(&id, "Primary").await.unwrap().unwrap();
    assert_eq!(Path::new(&primary.path), thumb.as_path(), "artwork stays");
    let _ = &fx.media;
}

#[tokio::test]
async fn without_the_screen_grabber_an_episode_lists_no_frame() {
    let fx = fixture("grab_off", &["Screen Grabber"]).await;
    let id = fx.episode_id().await;
    let grab = jf_api::screen_grab::grab_path(&fx.h.state.data_dir, &id);
    let _ = std::fs::remove_file(&grab);
    jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await;
    assert!(fx.item(&id).await["ImageTags"].get("Primary").is_none());
    // Made ahead all the same, for the image fallback, as before.
    assert!(grab.is_file());

    // Turned on, then off again: listed, then taken back.
    let options = json!({ "DisabledMetadataFetchers": ["TheMovieDb", "TVMaze"], "DisabledImageFetchers": ["TheMovieDb", "TVMaze"] });
    fx.h.state.db.set_library_options(&fx.library.id, &options.to_string()).await.unwrap();
    jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await;
    assert!(fx.item(&id).await["ImageTags"].get("Primary").is_some());
    let options = json!({ "DisabledMetadataFetchers": ["TheMovieDb", "TVMaze"], "DisabledImageFetchers": ["TheMovieDb", "TVMaze", "Screen Grabber"] });
    fx.h.state.db.set_library_options(&fx.library.id, &options.to_string()).await.unwrap();
    jf_api::routes::metadata::pregenerate_missing_thumbnails(&fx.h.state, None).await;
    assert!(fx.item(&id).await["ImageTags"].get("Primary").is_none());
}

#[tokio::test]
async fn a_refresh_lists_the_grab_when_no_provider_has_an_image() {
    let fx = fixture("grab_refresh", &[]).await;
    let id = fx.episode_id().await;
    let (st, _) = fx
        .h
        .json_req(
            Method::POST,
            &format!("/Items/{id}/Refresh?ImageRefreshMode=FullRefresh&ReplaceAllImages=true"),
            Some(&fx.token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let primary = fx.h.state.db.get_item_image(&id, "Primary").await.unwrap().expect("the grab");
    assert!(primary.is_screen_grab());
}

#[tokio::test]
async fn grabs_from_before_are_taken_again_once_in_place() {
    let fx = fixture("grab_migrate", &[]).await;
    let id = fx.episode_id().await;
    let old = jf_api::screen_grab::grab_path(&fx.h.state.data_dir, &id);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"an old frame").unwrap();
    // One no frame can be taken for again stays, rather than leaving nothing to show.
    let orphan = jf_api::screen_grab::grab_path(&fx.h.state.data_dir, "ffff0000000000000000000000000000");
    std::fs::write(&orphan, b"another old frame").unwrap();

    assert_eq!(jf_api::screen_grab::migrate(&fx.h.state).await, Some(1));
    assert!(std::fs::read(&old).unwrap().starts_with(&[0xFF, 0xD8]));
    assert_eq!(std::fs::read(&orphan).unwrap(), b"another old frame");
    assert_eq!(jf_api::screen_grab::pregenerate(&fx.h.state, None).await, 0);
    assert!(fx.item(&id).await["ImageTags"].get("Primary").is_some());
    // Only once.
    std::fs::write(&old, b"an old frame").unwrap();
    assert_eq!(jf_api::screen_grab::migrate(&fx.h.state).await, None);
    assert_eq!(std::fs::read(&old).unwrap(), b"an old frame");
}

#[tokio::test]
async fn a_refresh_lists_no_grab_for_a_movie() {
    let media = ScratchDir::new("grab_movie");
    let movie = media.path().join("Alpha (2001)/Alpha (2001).mkv");
    make_video(&movie);
    let h = TestHarness::new_with_media("grab_movie", media.path().to_path_buf()).await;
    let (token, _) = h.complete_setup_and_login().await;
    let library = h
        .state
        .db
        .create_library("Movies", "movies", &[media.path().to_string_lossy().into_owned()])
        .await
        .unwrap();
    let off = json!({ "DisabledMetadataFetchers": ["TheMovieDb", "TVMaze"], "DisabledImageFetchers": ["TheMovieDb", "TVMaze"] });
    h.state.db.set_library_options(&library.id, &off.to_string()).await.unwrap();
    jf_library::scan_library(&h.state.db, &library, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let id = h.state.db.get_item_by_path(&movie.to_string_lossy()).await.unwrap().unwrap().id;

    let url = format!("/Items/{id}/Refresh?ImageRefreshMode=FullRefresh&ReplaceAllImages=true");
    let (st, _) = h.json_req(Method::POST, &url, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    // The frame is made, but a movie's poster comes from the providers when it is first shown.
    assert!(jf_api::screen_grab::grab_path(&h.state.data_dir, &id).is_file());
    assert!(h.state.db.get_item_image(&id, "Primary").await.unwrap().is_none());
}

#[tokio::test]
async fn only_the_servers_own_grab_skips_the_image_folder_check() {
    let fx = fixture("grab_elsewhere", &[]).await;
    let id = fx.episode_id().await;
    // A row naming a `thumbs/<id>.jpg` outside the media and data folders.
    let elsewhere = ScratchDir::new("grab_elsewhere_out");
    let outside = elsewhere.path().join("thumbs").join(format!("{id}.jpg"));
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    let status = Command::new(ffmpeg_bin())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=16x16", "-frames:v", "1"])
        .arg(&outside)
        .status()
        .unwrap();
    assert!(status.success());
    fx.h.state.db.upsert_item_image(&id, "Primary", &outside.to_string_lossy()).await.unwrap();

    let req = http::Request::builder()
        .uri(format!("/Items/{id}/Images/Primary"))
        .header("X-Emby-Token", &fx.token)
        .body(axum::body::Body::empty())
        .unwrap();
    let (_, _, body) = fx.h.send(req).await;
    assert_ne!(body, std::fs::read(&outside).unwrap(), "a file outside the allowed folders was served");
}
