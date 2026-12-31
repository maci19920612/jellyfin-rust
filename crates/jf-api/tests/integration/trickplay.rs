//! Making, refreshing and deleting trickplay sheets: the task, the scan hook and deletion.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{ffmpeg_bin, ScratchDir, TestHarness};
use http::{Method, StatusCode};
use jf_api::trickplay::{self, settings, TrickplayOptions};
use jf_db::{LibraryRow, TrickplayInfoRow};
use serde_json::json;

/// A 30 s 320x240 H.264 + AAC episode in `media/Show/Season 01/`.
fn make_episode(media: &Path) -> PathBuf {
    let dir = media.join("Show").join("Season 01");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Show - S01E01.mkv");
    let status = Command::new(ffmpeg_bin())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=30:size=320x240:rate=10"])
        .args(["-f", "lavfi", "-i", "sine=duration=30"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "10"])
        .args(["-c:a", "aac", "-shortest"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    file
}

struct Fixture {
    h: TestHarness,
    token: String,
    _media: ScratchDir,
    file: PathBuf,
    library: LibraryRow,
    episode_id: String,
}

async fn fixture(name: &str) -> Fixture {
    let media = ScratchDir::new(name);
    let file = make_episode(media.path());
    let h = TestHarness::new_with_media(name, media.path().to_path_buf()).await;
    let (token, _) = h.complete_setup_and_login().await;
    let library = h
        .state
        .db
        .create_library("Shows", "tvshows", &[media.path().to_string_lossy().into_owned()])
        .await
        .unwrap();
    jf_library::scan_library(&h.state.db, &library, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let episode = h.state.db.get_item_by_path(&file.to_string_lossy()).await.unwrap().expect("scanned episode");
    settings::save(
        &h.state.db,
        &TrickplayOptions { interval: 5_000, width_resolutions: vec![160], tile_width: 3, tile_height: 3, ..Default::default() },
    )
    .await
    .unwrap();
    Fixture { h, token, _media: media, file, library, episode_id: episode.id }
}

impl Fixture {
    async fn set_switches(&self, switches: serde_json::Value) {
        let body = json!({ "Id": self.library.id, "LibraryOptions": switches });
        let (st, _) = self
            .h
            .json_req(Method::POST, "/Library/VirtualFolders/LibraryOptions", Some(&self.token), Some(body))
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }

    async fn rows(&self) -> Vec<TrickplayInfoRow> {
        self.h.state.db.get_trickplay_infos(&self.episode_id).await.unwrap()
    }

    fn data_root(&self) -> PathBuf {
        trickplay::data_root(&self.h.state.data_dir, &self.episode_id)
    }

    fn media_root(&self) -> PathBuf {
        self.file.parent().unwrap().join("Show - S01E01.trickplay")
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn the_task_makes_sheets_only_for_enabled_libraries_and_keeps_them_current() {
    let fx = fixture("tp_task").await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(fx.rows().await.is_empty(), "trickplay is off by default");
    assert!(!fx.data_root().exists());

    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let rows = fx.rows().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!((row.width, row.height, row.tile_width, row.tile_height), (160, 120, 3, 3));
    assert_eq!((row.thumbnail_count, row.interval_ms), (6, 5_000));
    assert!(row.bandwidth > 0);
    assert_eq!(row.media_dir, None);
    assert_eq!(names(&fx.data_root()), ["160 - 3x3"]);
    assert_eq!(names(&fx.data_root().join("160 - 3x3")), ["0.jpg"]);
    let task = fx.h.state.tasks.get(trickplay::TASK_ID).await.expect("task listed");
    assert_eq!(task.name, "Generate Trickplay Images");

    // Nothing changed: nothing is made again.
    let item = fx.h.state.db.get_item_by_id(&fx.episode_id).await.unwrap().unwrap();
    let options = settings::load(&fx.h.state.db).await.unwrap();
    let switches = jf_api::trickplay::LibraryTrickplay { enable_trickplay_image_extraction: true, ..Default::default() };
    let cancel = fx.h.state.trickplay.token();
    let again = trickplay::refresh_item(&fx.h.state, &item, &options, switches, &cancel).await.unwrap();
    assert_eq!(again, trickplay::Refreshed::Current);

    // New tile sizes and widths: the old sheets go, new ones come.
    settings::save(
        &fx.h.state.db,
        &TrickplayOptions { interval: 5_000, width_resolutions: vec![160, 1280], tile_width: 2, tile_height: 2, ..Default::default() },
    )
    .await
    .unwrap();
    trickplay::run_task(&fx.h.state).await.unwrap();
    let widths: Vec<i64> = fx.rows().await.iter().map(|r| r.width).collect();
    // 1280 is wider than the video: its own width instead.
    assert_eq!(widths, [160, 320]);
    assert_eq!(names(&fx.data_root()), ["160 - 2x2", "320 - 2x2"]);
    assert_eq!(names(&fx.data_root().join("160 - 2x2")), ["0.jpg", "1.jpg"]);

    // The file changes: made again.
    let before = fx.rows().await[0].created_at.clone();
    let file = std::fs::OpenOptions::new().append(true).open(&fx.file).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    drop(file);
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_ne!(fx.rows().await[0].created_at, before);

    // Trickplay off: the sheets go.
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": false })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(fx.rows().await.is_empty());
    assert!(!fx.data_root().exists());
    assert!(!fx.h.state.data_dir.join("trickplay").join(&fx.episode_id[..2]).exists());
}

#[tokio::test]
async fn sheets_saved_with_media_move_when_the_switch_changes() {
    let fx = fixture("tp_media").await;
    // The folder of a job a crash interrupted goes.
    std::fs::create_dir_all(fx.media_root().join(".tmp-interrupted/160 - 3x3")).unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let rows = fx.rows().await;
    // The canonical folder of the video.
    let canonical = std::fs::canonicalize(fx.file.parent().unwrap()).unwrap().join("Show - S01E01.trickplay");
    assert_eq!(rows[0].media_dir.as_deref(), Some(canonical.to_string_lossy().as_ref()));
    assert_eq!(names(&fx.media_root()), ["160 - 3x3"]);
    assert!(!fx.data_root().exists());
    // A stray folder of the same name in the data folder is not taken for the sheets.
    std::fs::create_dir_all(fx.data_root().join("160 - 3x3")).unwrap();
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(!fx.data_root().exists());
    assert_eq!(names(&fx.media_root()), ["160 - 3x3"]);

    fx.set_switches(json!({ "SaveTrickplayWithMedia": false })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(fx.rows().await[0].media_dir, None);
    assert!(!fx.media_root().exists());
    assert_eq!(names(&fx.data_root()), ["160 - 3x3"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_trickplay_folder_next_to_the_video_is_not_written_through() {
    let fx = fixture("tp_link").await;
    let elsewhere = ScratchDir::new("tp_link_target");
    std::os::unix::fs::symlink(elsewhere.path(), fx.media_root()).unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(fx.rows().await.is_empty());
    assert!(names(elsewhere.path()).is_empty());
}

#[tokio::test]
async fn a_scan_makes_sheets_where_asked_and_drops_those_of_removed_files() {
    let before = chrono::Utc::now();
    let fx = fixture("tp_scan").await;
    let mut options = settings::load(&fx.h.state.db).await.unwrap();
    options.scan_behavior = settings::ScanBehavior::Blocking;
    settings::save(&fx.h.state.db, &options).await.unwrap();

    // Enabled, but not during scans: nothing.
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::after_scan(&fx.h.state, before).await;
    assert!(fx.rows().await.is_empty());

    // The episode is new since `before`.
    fx.set_switches(json!({ "ExtractTrickplayImagesDuringLibraryScan": true })).await;
    trickplay::after_scan(&fx.h.state, before).await;
    assert_eq!(fx.rows().await.len(), 1);

    std::fs::remove_file(&fx.file).unwrap();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    assert!(fx.h.state.db.get_item_by_id(&fx.episode_id).await.unwrap().is_none());
    // A folder of sheets nothing lists goes too.
    let stray = trickplay::data_root(&fx.h.state.data_dir, "ffff0000000000000000000000000000");
    std::fs::create_dir_all(stray.join("160 - 3x3")).unwrap();
    trickplay::after_scan(&fx.h.state, chrono::Utc::now()).await;
    assert!(fx.rows().await.is_empty());
    assert!(!fx.data_root().exists());
    assert!(!stray.exists());
}

#[tokio::test]
async fn deleting_an_item_deletes_its_sheets() {
    let fx = fixture("tp_delete").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(fx.media_root().is_dir());

    let (st, _) = fx
        .h
        .json_req(Method::DELETE, &format!("/Items/{}", fx.episode_id), Some(&fx.token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(fx.rows().await.is_empty());
    assert!(!fx.media_root().exists());
    assert!(!fx.file.exists());
}

#[tokio::test]
async fn deleting_a_video_removes_a_trickplay_folder_nothing_lists() {
    let fx = fixture("tp_delete_untracked").await;
    // As upstream Jellyfin leaves them.
    std::fs::create_dir_all(fx.media_root().join("320 - 10x10")).unwrap();
    std::fs::write(fx.media_root().join("320 - 10x10/0.jpg"), b"jpeg").unwrap();
    let (st, _) = fx
        .h
        .json_req(Method::DELETE, &format!("/Items/{}", fx.episode_id), Some(&fx.token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!fx.media_root().exists());
}

#[tokio::test]
async fn the_running_task_can_be_cancelled() {
    let fx = fixture("tp_cancel").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    let state = fx.h.state.clone();
    fx.h.state.trickplay.cancel();
    // A token taken after a cancel is live; one taken before is not.
    let token = fx.h.state.trickplay.token();
    assert!(!token.is_cancelled());
    let run = tokio::spawn(async move { trickplay::run_task(&state).await });
    fx.h.state.trickplay.cancel();
    assert!(token.is_cancelled());
    let result = run.await.unwrap();
    // Either it was stopped, or it had finished its one video first.
    assert!(result.is_ok() || result == Err("Cancelled".to_string()), "{result:?}");

    let viewer = crate::common::test_plugin::login_as_viewer(&fx.h, &fx.token).await;
    let url = format!("/ScheduledTasks/Running/{}", trickplay::TASK_ID);
    let (st, _) = fx.h.json_req(Method::DELETE, &url, Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = fx.h.json_req(Method::DELETE, &url, Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

/// Logs in as a new non-admin user, "viewer"; returns their token and id.
async fn viewer(fx: &Fixture) -> (String, String) {
    let token = crate::common::test_plugin::login_as_viewer(&fx.h, &fx.token).await;
    let user = fx.h.state.db.get_user_by_name("viewer").await.unwrap().unwrap();
    (token, user.id)
}

async fn get(h: &TestHarness, uri: &str, token: Option<&str>, etag: Option<&str>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let mut req = http::Request::builder().uri(uri);
    if let Some(token) = token {
        req = req.header("X-Emby-Token", token);
    }
    if let Some(etag) = etag {
        req = req.header(http::header::IF_NONE_MATCH, etag);
    }
    h.send(req.body(axum::body::Body::empty()).unwrap()).await
}

#[tokio::test]
async fn the_playlist_and_sheets_are_served_with_a_scoped_token() {
    let fx = fixture("tp_endpoints").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let id = &fx.episode_id;

    let (st, headers, body) = get(&fx.h, &format!("/Videos/{id}/Trickplay/160/tiles.m3u8"), Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[http::header::CONTENT_TYPE], "application/x-mpegURL");
    let playlist = String::from_utf8(body).unwrap();
    assert!(playlist.starts_with("#EXTM3U\n"), "{playlist}");
    assert!(playlist.contains("#EXT-X-IMAGES-ONLY\n"), "{playlist}");
    assert!(playlist.contains("#EXTINF:30,\n#EXT-X-TILES:RESOLUTION=160x120,LAYOUT=3x3,DURATION=5\n"), "{playlist}");
    assert!(!playlist.contains(&fx.token), "the session token must not be in the playlist");
    let sheet_url = playlist.lines().find(|l| l.starts_with("0.jpg?")).unwrap();
    // With the sheets' version, which changes when they are made again.
    assert!(sheet_url.starts_with(&format!("0.jpg?MediaSourceId={id}&v=5000-3x3-6-")), "{sheet_url}");
    assert!(sheet_url.contains("&stream_token=st1."), "{sheet_url}");

    // The sheet URL works on its own, as a CSS background would fetch it.
    let url = format!("/Videos/{id}/Trickplay/160/{sheet_url}");
    let (st, headers, jpeg) = get(&fx.h, &url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[http::header::CONTENT_TYPE], "image/jpeg");
    // A day: sheets made again from a replaced file may keep their URL.
    assert_eq!(headers[http::header::CACHE_CONTROL], "private, max-age=86400");
    assert_eq!(&jpeg[..2], [0xFF, 0xD8]);
    let etag = headers[http::header::ETAG].to_str().unwrap().to_string();
    let (st, _, body) = get(&fx.h, &url, None, Some(&etag)).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    // The token covers images only, not the video.
    let token = sheet_url.split("stream_token=").nth(1).unwrap();
    let (st, _, _) = get(&fx.h, &format!("/Videos/{id}/stream?static=true&stream_token={token}"), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Upstream's route name, and the session token as upstream clients send it.
    let (st, headers, _) = get(&fx.h, &format!("/Videos/{id}/TrickPlay/160/0.jpg?ApiKey={}", fx.token), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[http::header::CACHE_CONTROL], "private, max-age=86400");
    let (st, _, _) = get(&fx.h, &format!("/Videos/{id}/TrickPlay/160/tiles.m3u8?MediaSourceId={id}"), Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::OK);

    for missing in [
        format!("/Videos/{id}/Trickplay/320/tiles.m3u8"),
        format!("/Videos/{id}/Trickplay/160/1.jpg"),
        format!("/Videos/{id}/Trickplay/160/-1.jpg"),
        format!("/Videos/{id}/Trickplay/160/0.png"),
        format!("/Videos/{id}/Trickplay/abc/0.jpg"),
        format!("/Videos/{id}/Trickplay/160/0.jpg?MediaSourceId=ffff0000000000000000000000000000"),
    ] {
        let (st, _, _) = get(&fx.h, &missing, Some(&fx.token), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }
    let (st, _, _) = get(&fx.h, &format!("/Videos/{id}/Trickplay/160/0.jpg"), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = get(&fx.h, &format!("/Videos/{id}/Trickplay/160/0.jpg?stream_token=st1.forged.sig"), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sheets_follow_library_access_and_parental_ratings() {
    let fx = fixture("tp_access").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let id = fx.episode_id.clone();
    let sheet = format!("/Videos/{id}/Trickplay/160/0.jpg");
    let playlist = format!("/Videos/{id}/Trickplay/160/tiles.m3u8");

    let (viewer_token, viewer_id) = viewer(&fx).await;
    assert_eq!(get(&fx.h, &sheet, Some(&viewer_token), None).await.0, StatusCode::OK);
    // An images token of the viewer works like their session.
    let (st, minted) = fx.h.json_req(Method::POST, "/Auth/ImageToken", Some(&viewer_token), None).await;
    assert_eq!(st, StatusCode::OK);
    let images = minted["StreamToken"].as_str().unwrap().to_string();
    let with_token = format!("{sheet}?stream_token={images}");
    assert_eq!(get(&fx.h, &with_token, None, None).await.0, StatusCode::OK);

    // Without access to the library: as if there were nothing.
    let other = fx.h.state.db.create_library("Other", "movies", &[]).await.unwrap();
    let policy = json!({ "EnableAllFolders": false, "EnabledFolders": [other.id] });
    let (st, _) = fx.h.json_req(Method::POST, &format!("/Users/{viewer_id}/Policy"), Some(&fx.token), Some(policy)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    for url in [&sheet, &playlist] {
        assert_eq!(get(&fx.h, url, Some(&viewer_token), None).await.0, StatusCode::NOT_FOUND, "{url}");
    }
    assert_eq!(get(&fx.h, &with_token, None, None).await.0, StatusCode::NOT_FOUND);

    // Above the viewer's parental rating: the same.
    let policy = json!({ "EnableAllFolders": true, "EnabledFolders": [], "MaxParentalRating": 10 });
    let (st, _) = fx.h.json_req(Method::POST, &format!("/Users/{viewer_id}/Policy"), Some(&fx.token), Some(policy)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(get(&fx.h, &sheet, Some(&viewer_token), None).await.0, StatusCode::OK);
    let mut item = fx.h.state.db.get_item_by_id(&id).await.unwrap().unwrap();
    item.official_rating = Some("TV-MA".into());
    fx.h.state.db.upsert_item(&item).await.unwrap();
    for url in [&sheet, &playlist] {
        assert_eq!(get(&fx.h, url, Some(&viewer_token), None).await.0, StatusCode::NOT_FOUND, "{url}");
    }
    // The admin still sees it.
    assert_eq!(get(&fx.h, &sheet, Some(&fx.token), None).await.0, StatusCode::OK);

    // A token for another item's media does not cover these sheets.
    let (st, minted) = fx
        .h
        .json_req(Method::POST, &format!("/Items/{}/StreamToken", other.id), Some(&fx.token), None)
        .await;
    if st == StatusCode::OK {
        let token = minted["StreamToken"].as_str().unwrap();
        assert_eq!(get(&fx.h, &format!("{sheet}?stream_token={token}"), None, None).await.0, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn items_list_their_sheets_when_asked() {
    let fx = fixture("tp_dto").await;
    let id = fx.episode_id.clone();
    // A single item always has the field: empty before any sheets are made.
    let (st, item) = fx.h.json_req(Method::GET, &format!("/Items/{id}"), Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(item["Trickplay"], json!({}));

    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let (_, item) = fx.h.json_req(Method::GET, &format!("/Items/{id}"), Some(&fx.token), None).await;
    let info = &item["Trickplay"][&id]["160"];
    assert_eq!(info["Width"], 160);
    assert_eq!(info["Height"], 120);
    assert_eq!(info["TileWidth"], 3);
    assert_eq!(info["TileHeight"], 3);
    assert_eq!(info["ThumbnailCount"], 6);
    assert_eq!(info["Interval"], 5000);
    assert!(info["Bandwidth"].as_i64().unwrap() > 0);
    // Keyed by the media source.
    assert_eq!(item["MediaSources"][0]["Id"], id);

    let list = "/Items?Recursive=true&IncludeItemTypes=Episode";
    let (_, plain) = fx.h.json_req(Method::GET, list, Some(&fx.token), None).await;
    assert!(plain["Items"][0].get("Trickplay").is_none(), "only when asked for");
    let (_, asked) = fx
        .h
        .json_req(Method::GET, &format!("{list}&Fields=Chapters,Trickplay"), Some(&fx.token), None)
        .await;
    assert_eq!(asked["Items"][0]["Trickplay"][&id]["160"]["ThumbnailCount"], 6);

    // Folders have none.
    let (_, series) = fx
        .h
        .json_req(Method::GET, "/Items?Recursive=true&IncludeItemTypes=Series&Fields=trickplay", Some(&fx.token), None)
        .await;
    assert!(series["Items"][0].get("Trickplay").is_none());
}

#[tokio::test]
async fn a_playlist_fetched_with_an_item_token_hands_out_no_wider_token() {
    let fx = fixture("tp_scope").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let id = fx.episode_id.clone();
    let (st, minted) = fx.h.json_req(Method::POST, &format!("/Items/{id}/StreamToken"), Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::OK);
    let item_token = minted["StreamToken"].as_str().unwrap().to_string();

    let url = format!("/Videos/{id}/Trickplay/160/tiles.m3u8?stream_token={item_token}");
    let (st, _, body) = get(&fx.h, &url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    let playlist = String::from_utf8(body).unwrap();
    let sheet_url = playlist.lines().find(|l| l.starts_with("0.jpg?")).unwrap();
    let embedded = sheet_url.split("stream_token=").nth(1).unwrap();
    // It still fetches this item's sheets...
    let (st, _, _) = get(&fx.h, &format!("/Videos/{id}/Trickplay/160/{sheet_url}"), None, None).await;
    assert_eq!(st, StatusCode::OK);
    // ...but not the images of other items, as an images token would.
    let series = fx.h.state.db.get_item_by_id(&id).await.unwrap().unwrap().series_id.unwrap();
    let (st, _, _) = get(&fx.h, &format!("/Items/{series}/Images/Primary?stream_token={embedded}"), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sheets_stay_while_the_file_is_unreachable() {
    let fx = fixture("tp_offline").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(fx.rows().await.len(), 1);

    // As a share that is not mounted: the item is still in the library, its file is not there.
    let away = fx.file.with_extension("away");
    std::fs::rename(&fx.file, &away).unwrap();
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(fx.rows().await.len(), 1);
    assert_eq!(names(&fx.data_root()), ["160 - 3x3"]);

    std::fs::rename(&away, &fx.file).unwrap();
    let before = fx.rows().await[0].created_at.clone();
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(fx.rows().await[0].created_at, before, "nothing to make again");
}

#[cfg(unix)]
#[tokio::test]
async fn nothing_is_deleted_through_a_trickplay_folder_swapped_for_a_link() {
    let fx = fixture("tp_swap").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(names(&fx.media_root()), ["160 - 3x3"]);

    // Someone with access to the media folder swaps it for a link to a folder of the same layout.
    let elsewhere = ScratchDir::new("tp_swap_target");
    std::fs::create_dir_all(elsewhere.path().join("160 - 3x3")).unwrap();
    std::fs::create_dir_all(elsewhere.path().join(".tmp-x")).unwrap();
    std::fs::remove_dir_all(fx.media_root()).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), fx.media_root()).unwrap();

    fx.set_switches(json!({ "EnableTrickplayImageExtraction": false })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(fx.rows().await.is_empty());
    assert_eq!(names(elsewhere.path()), [".tmp-x", "160 - 3x3"]);
}

#[tokio::test]
async fn a_video_narrower_than_the_widths_is_made_once() {
    let fx = fixture("tp_narrow").await;
    // No stream information, as when probing failed: the 320 px video's width is not known.
    let mut item = fx.h.state.db.get_item_by_id(&fx.episode_id).await.unwrap().unwrap();
    item.media_streams_json = "[]".into();
    fx.h.state.db.upsert_item(&item).await.unwrap();
    settings::save(
        &fx.h.state.db,
        &TrickplayOptions { interval: 5_000, width_resolutions: vec![1280], tile_width: 3, tile_height: 3, ..Default::default() },
    )
    .await
    .unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();
    let rows = fx.rows().await;
    assert_eq!(rows.iter().map(|r| r.width).collect::<Vec<_>>(), [320]);
    let made = rows[0].created_at.clone();
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert_eq!(fx.rows().await[0].created_at, made, "made once, not on every run");
}

#[tokio::test]
async fn two_videos_of_one_name_do_not_share_a_trickplay_folder() {
    let fx = fixture("tp_stem").await;
    let twin = fx.file.with_extension("mp4");
    std::fs::copy(&fx.file, &twin).unwrap();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let twin_id = fx.h.state.db.get_item_by_path(&twin.to_string_lossy()).await.unwrap().unwrap().id;
    assert_ne!(twin_id, fx.episode_id);
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "SaveTrickplayWithMedia": true })).await;
    trickplay::run_task(&fx.h.state).await.unwrap();

    let db = &fx.h.state.db;
    let first = db.get_trickplay_infos(&fx.episode_id).await.unwrap();
    let second = db.get_trickplay_infos(&twin_id).await.unwrap();
    assert_eq!((first.len(), second.len()), (1, 1));
    // One keeps the folder next to the media, the other its own in the data folder.
    assert_eq!(
        [&first[0], &second[0]].iter().filter(|r| r.media_dir.is_some()).count(),
        1,
        "{first:?} {second:?}"
    );
    let (owner, other) = if first[0].media_dir.is_some() { (&fx.episode_id, &twin_id) } else { (&twin_id, &fx.episode_id) };
    let other_dir = trickplay::sheet_dir(&fx.h.state.data_dir, &db.get_trickplay_infos(other).await.unwrap()[0]);
    assert!(other_dir.join("0.jpg").is_file());
    // Running again changes nothing.
    trickplay::run_task(&fx.h.state).await.unwrap();
    assert!(db.get_trickplay_infos(other).await.unwrap()[0].media_dir.is_none());

    let (st, _) = fx.h.json_req(Method::DELETE, &format!("/Items/{owner}"), Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(other_dir.join("0.jpg").is_file());
    assert_eq!(db.get_trickplay_infos(other).await.unwrap().len(), 1);
}

/// Waits for the episode's sheets that a scan makes in the background.
async fn wait_for_rows(fx: &Fixture) -> Vec<TrickplayInfoRow> {
    for _ in 0..400 {
        let rows = fx.rows().await;
        if !rows.is_empty() {
            return rows;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Vec::new()
}

#[tokio::test]
async fn a_blocking_scan_waits_for_new_and_changed_videos_only() {
    let fx = fixture("tp_scan_new").await;
    let db = &fx.h.state.db;
    let mut options = settings::load(db).await.unwrap();
    options.scan_behavior = settings::ScanBehavior::Blocking;
    settings::save(db, &options).await.unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "ExtractTrickplayImagesDuringLibraryScan": true }))
        .await;

    // A video found by the scan has its sheets when the scan ends; one that was there before
    // gets them afterwards, in the background.
    let scan = chrono::Utc::now();
    let second = fx.file.with_file_name("Show - S01E02.mkv");
    std::fs::copy(&fx.file, &second).unwrap();
    jf_library::scan_library(db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    trickplay::after_scan(&fx.h.state, scan).await;
    let new_id = db.get_item_by_path(&second.to_string_lossy()).await.unwrap().unwrap().id;
    assert_eq!(db.get_trickplay_infos(&new_id).await.unwrap().len(), 1);
    assert_eq!(wait_for_rows(&fx).await.len(), 1);

    // A video whose file changed gets new ones; an unchanged one keeps its own.
    let made = fx.rows().await[0].created_at.clone();
    let kept = db.get_trickplay_infos(&new_id).await.unwrap()[0].created_at.clone();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    std::fs::File::options().write(true).open(&fx.file).unwrap().set_modified(later).unwrap();
    let scan = chrono::Utc::now();
    jf_library::scan_library(db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    trickplay::after_scan(&fx.h.state, scan).await;
    assert_ne!(fx.rows().await[0].created_at, made);
    assert_eq!(db.get_trickplay_infos(&new_id).await.unwrap()[0].created_at, kept);
}

#[tokio::test]
async fn a_scan_makes_sheets_for_videos_scanned_before_trickplay_was_switched_on() {
    // The fixture's episode was scanned with trickplay off; the switches go on, then a rescan.
    let fx = fixture("tp_scan_gaps").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "ExtractTrickplayImagesDuringLibraryScan": true }))
        .await;
    let scan = chrono::Utc::now();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    trickplay::after_scan(&fx.h.state, scan).await;
    assert_eq!(wait_for_rows(&fx).await.len(), 1);
}

#[tokio::test]
async fn a_scan_fills_no_gaps_where_extracting_during_scans_is_off() {
    let fx = fixture("tp_scan_gaps_off").await;
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "ExtractTrickplayImagesDuringLibraryScan": false }))
        .await;
    let scan = chrono::Utc::now();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    trickplay::after_scan(&fx.h.state, scan).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(fx.rows().await.is_empty());
}

#[tokio::test]
async fn a_metadata_refresh_scan_makes_sheets_of_new_videos() {
    let fx = fixture("tp_refresh_scan").await;
    let db = &fx.h.state.db;
    let mut options = settings::load(db).await.unwrap();
    options.scan_behavior = settings::ScanBehavior::Blocking;
    settings::save(db, &options).await.unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "ExtractTrickplayImagesDuringLibraryScan": true }))
        .await;
    let second = fx.file.with_file_name("Show - S01E02.mkv");
    std::fs::copy(&fx.file, &second).unwrap();

    let (st, _) = fx.h.json_req(Method::POST, "/Library/VirtualFolders/RefreshMetadata?name=Shows", Some(&fx.token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let mut rows = Vec::new();
    for _ in 0..200 {
        let item = db.get_item_by_path(&second.to_string_lossy()).await.unwrap();
        if let Some(item) = item {
            rows = db.get_trickplay_infos(&item.id).await.unwrap();
            if !rows.is_empty() {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(rows.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_trickplay_folder_that_cannot_be_deleted_does_not_stop_deleting_a_season() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture("tp_delete_locked").await;
    let second = fx.file.with_file_name("Show - S01E02.mkv");
    std::fs::copy(&fx.file, &second).unwrap();
    jf_library::scan_library(&fx.h.state.db, &fx.library, &fx.h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let db = &fx.h.state.db;
    let second_id = db.get_item_by_path(&second.to_string_lossy()).await.unwrap().unwrap().id;
    let season = db.get_item_by_id(&fx.episode_id).await.unwrap().unwrap().season_id.unwrap();
    // Folders upstream Jellyfin left, as another user: their files cannot be deleted.
    let mut locked = Vec::new();
    for file in [&fx.file, &second] {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let sheets = file.with_file_name(format!("{stem}.trickplay")).join("320 - 10x10");
        std::fs::create_dir_all(&sheets).unwrap();
        std::fs::write(sheets.join("0.jpg"), b"jpeg").unwrap();
        std::fs::set_permissions(&sheets, std::fs::Permissions::from_mode(0o555)).unwrap();
        locked.push(sheets);
    }

    let _ = fx.h.json_req(Method::DELETE, &format!("/Items/{season}"), Some(&fx.token), None).await;
    // Both episodes went, whatever is left of the folders.
    let gone = (!fx.file.exists(), !second.exists());
    let rows = (
        db.get_item_by_id(&fx.episode_id).await.unwrap().is_none(),
        db.get_item_by_id(&second_id).await.unwrap().is_none(),
    );
    for sheets in &locked {
        let _ = std::fs::set_permissions(sheets, std::fs::Permissions::from_mode(0o755));
    }
    assert_eq!((gone, rows), ((true, true), (true, true)));
}

#[tokio::test]
async fn a_blocking_scan_reports_new_items_before_their_sheets_are_made() {
    let fx = fixture("tp_scan_notify").await;
    let db = &fx.h.state.db;
    let mut options = settings::load(db).await.unwrap();
    options.scan_behavior = settings::ScanBehavior::Blocking;
    settings::save(db, &options).await.unwrap();
    fx.set_switches(json!({ "EnableTrickplayImageExtraction": true, "ExtractTrickplayImagesDuringLibraryScan": true }))
        .await;
    let second = fx.file.with_file_name("Show - S01E02.mkv");
    std::fs::copy(&fx.file, &second).unwrap();
    let mut events = fx.h.state.ws_hub.subscribe();

    assert!(fx.h.state.trigger_library_scan());
    let changed = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while let Ok(event) = events.recv().await {
            if format!("{event:?}").contains("LibraryChanged") {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(changed, Ok(true));
    let id = db.get_item_by_path(&second.to_string_lossy()).await.unwrap().unwrap().id;
    assert!(db.get_trickplay_infos(&id).await.unwrap().is_empty(), "clients hear of the episode first");
    // The scan still waits for them, as Blocking says.
    let mut rows = Vec::new();
    for _ in 0..200 {
        rows = db.get_trickplay_infos(&id).await.unwrap();
        if !rows.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(rows.len(), 1);
}
