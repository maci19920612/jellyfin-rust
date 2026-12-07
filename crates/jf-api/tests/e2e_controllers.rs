use std::path::PathBuf;
use std::process::Command;

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use jf_api::routes::plugins::discover_plugins;
use jf_api::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

struct TestHarness {
    app: Router,
    state: AppState,
    tmp_dir: PathBuf,
}

impl TestHarness {
    async fn new(name: &str) -> Self {
        jf_media::ensure_ffmpeg_init();
        let tmp_dir = std::env::temp_dir().join(format!(
            "jf_e2e_{}_{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db = jf_db::connect_in_memory().await.expect("in-memory db");
        let state = AppState::new(db, tmp_dir.clone());
        let app = build_router(state.clone());
        Self {
            app,
            state,
            tmp_dir,
        }
    }

    async fn new_with_media(name: &str, media_dir: PathBuf) -> Self {
        jf_media::ensure_ffmpeg_init();
        let tmp_dir = std::env::temp_dir().join(format!(
            "jf_e2e_{}_{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db = jf_db::connect_in_memory().await.expect("in-memory db");
        let state = AppState::new(db, tmp_dir.clone()).with_media_dir(media_dir);
        let app = build_router(state.clone());
        Self {
            app,
            state,
            tmp_dir,
        }
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let resp = self.app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 32 * 1024 * 1024)
            .await
            .expect("read body")
            .to_vec();
        (status, headers, bytes)
    }

    async fn json_req(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = token {
            builder = builder.header("X-Emby-Token", tok);
        }
        let req = if let Some(b) = body {
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let (status, _, bytes) = self.send(req).await;
        let val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
        };
        (status, val)
    }

    async fn complete_setup_and_login(&self) -> (String, String) {
        let (st, _) = self
            .json_req(
                Method::POST,
                "/Startup/User",
                None,
                Some(json!({ "Name": "admin", "Password": "secret" })),
            )
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let (st, _) = self
            .json_req(Method::POST, "/Startup/Complete", None, None)
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let req = Request::builder()
            .method(Method::POST)
            .uri("/Users/AuthenticateByName")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                "X-Emby-Authorization",
                r#"MediaBrowser Client="TestClient", Device="TestDevice", DeviceId="dev-1", Version="1.0.0""#,
            )
            .body(Body::from(
                json!({ "Username": "admin", "Pw": "secret" }).to_string(),
            ))
            .unwrap();
        let (st, _, bytes) = self.send(req).await;
        assert_eq!(st, StatusCode::OK);
        let auth: Value = serde_json::from_slice(&bytes).unwrap();
        let token = auth["AccessToken"].as_str().unwrap().to_string();
        let user_id = auth["User"]["Id"].as_str().unwrap().to_string();
        (token, user_id)
    }
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp_dir);
    }
}

fn generate_mkv_fixture(out_path: &std::path::Path) -> bool {
    let srt_path = out_path.with_extension("tmp.srt");
    let _ = std::fs::write(
        &srt_path,
        "1\n00:00:00,100 --> 00:00:02,000\nHello from embedded subtitle!\n",
    );
    let ffmpeg_bin = if std::path::Path::new("/opt/homebrew/bin/ffmpeg").exists() {
        "/opt/homebrew/bin/ffmpeg"
    } else {
        "ffmpeg"
    };
    let status = Command::new(ffmpeg_bin)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=24:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-i",
        ])
        .arg(&srt_path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map",
            "2:s:0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
            "-c:a",
            "eac3",
            "-ac",
            "6",
            "-b:a",
            "384k",
            "-c:s",
            "subrip",
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:s:0",
            "language=eng",
        ])
        .arg(out_path)
        .status();
    let _ = std::fs::remove_file(&srt_path);
    matches!(status, Ok(s) if s.success())
}

#[tokio::test]
async fn startup_wizard_branding_and_system_endpoints() {
    let h = TestHarness::new("startup").await;

    // Health + Ping + Public Info
    let (st, _, body) = h
        .send(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(String::from_utf8_lossy(&body), "Healthy");

    let (st, pub_info) = h
        .json_req(Method::GET, "/System/Info/Public", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_info["StartupWizardCompleted"], false);
    assert!(pub_info["Id"].as_str().unwrap().len() >= 16);

    // Startup configuration before completion
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Startup/Configuration",
            None,
            Some(json!({ "UICulture": "en-US", "MetadataCountryCode": "US" })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, cfg) = h
        .json_req(Method::GET, "/Startup/Configuration", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["UICulture"], "en-US");

    // Branding before auth
    let (st, brand) = h
        .json_req(Method::GET, "/Branding/Configuration", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(brand.is_object());

    let (st, _, _) = h
        .send(
            Request::builder()
                .uri("/Branding/Css")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Complete setup and verify startup routes are locked (403)
    let (token, _) = h.complete_setup_and_login().await;
    let (st, _) = h
        .json_req(Method::POST, "/Startup/Complete", None, None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // TimeSync, Localization, Environment, System/Info
    let (st, utc) = h.json_req(Method::GET, "/GetUtcTime", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(utc["RequestReceptionTime"].is_string());

    let (st, cultures) = h
        .json_req(Method::GET, "/Localization/Cultures", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!cultures.as_array().unwrap().is_empty());

    let (st, countries) = h
        .json_req(Method::GET, "/Localization/Countries", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!countries.as_array().unwrap().is_empty());

    let (st, info) = h
        .json_req(Method::GET, "/System/Info", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["StartupWizardCompleted"], true);

    let (st, drives) = h
        .json_req(Method::GET, "/Environment/Drives", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!drives.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn users_auth_api_keys_devices_and_display_prefs() {
    let h = TestHarness::new("users").await;
    let (admin_token, admin_id) = h.complete_setup_and_login().await;

    // /Users/Me
    let (st, me) = h
        .json_req(Method::GET, "/Users/Me", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me["Id"], admin_id);
    assert_eq!(me["Policy"]["IsAdministrator"], true);

    // Create normal user
    let (st, created) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&admin_token),
            Some(json!({ "Name": "alice", "Password": "pw123" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_id = created["Id"].as_str().unwrap().to_string();

    // Disable alice -> login must fail with 403
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{alice_id}/Policy"),
            Some(&admin_token),
            Some(json!({ "IsAdministrator": false, "IsDisabled": true })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "alice", "Pw": "pw123" })),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // API Keys CRUD + auth using API key
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Auth/Keys?app=IntegrationTest",
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, keys) = h
        .json_req(Method::GET, "/Auth/Keys", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let api_key = keys["Items"][0]["AccessToken"].as_str().unwrap().to_string();

    // Authenticate an admin endpoint with the generated API key
    let (st, _) = h
        .json_req(Method::GET, "/System/Info", Some(&api_key), None)
        .await;
    assert_eq!(st, StatusCode::OK);

    // Activity Log
    let (st, log) = h
        .json_req(
            Method::GET,
            "/System/ActivityLog/Entries",
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(log["TotalRecordCount"].as_i64().unwrap() >= 1);

    // Devices & DisplayPreferences & QuickConnect
    let (st, devs) = h
        .json_req(Method::GET, "/Devices", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(devs["TotalRecordCount"].as_i64().unwrap() >= 1);

    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/DisplayPreferences/usersettings?userId={admin_id}&client=web"),
            Some(&admin_token),
            Some(json!({ "CustomPrefs": { "theme": "dark" } })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, prefs) = h
        .json_req(
            Method::GET,
            &format!("/DisplayPreferences/usersettings?userId={admin_id}&client=web"),
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prefs["CustomPrefs"]["theme"], "dark");

    let (st, qc) = h
        .json_req(Method::GET, "/QuickConnect/Enabled", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(qc.is_boolean());

    // Delete alice
    let (st, _) = h
        .json_req(
            Method::DELETE,
            &format!("/Users/{alice_id}"),
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn library_scan_metadata_thumbnails_subtitles_and_native_transcode_e2e() {
    let h = TestHarness::new("media_e2e").await;
    let (token, user_id) = h.complete_setup_and_login().await;

    // Build media directory: TV Show + Season + Episode MKV (H.264 + EAC3 5.1 + SubRip)
    let media_root = h.tmp_dir.join("media");
    let ep_dir = media_root.join("The Boys").join("Season 05");
    std::fs::create_dir_all(&ep_dir).unwrap();
    let ep_path = ep_dir.join("The Boys S05E05 One-Shots.mkv");
    if !generate_mkv_fixture(&ep_path) {
        eprintln!("skipping media E2E fixture generation: ffmpeg CLI unavailable");
        return;
    }

    // Write matching NFO metadata alongside episode
    std::fs::write(
        ep_dir.join("The Boys S05E05 One-Shots.nfo"),
        r#"<?xml version="1.0" encoding="utf-8"?>
<episodedetails>
  <title>One-Shots</title>
  <plot>Test episode plot.</plot>
  <rating>8.7</rating>
  <genre>Action</genre>
  <studio>Prime Video</studio>
  <actor><name>Karl Urban</name><role>Billy Butcher</role></actor>
</episodedetails>"#,
    )
    .unwrap();

    // Register virtual folder
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Library/VirtualFolders?name=Shows&collectionType=tvshows&refreshLibrary=false",
            Some(&token),
            Some(json!({
                "LibraryOptions": {
                    "PathInfos": [{ "Path": media_root.to_string_lossy() }]
                }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Run scanner synchronously for deterministic test assertions
    let summary = jf_library::scan_all_libraries(&h.state.db).await.unwrap();
    assert_eq!(summary.libraries_scanned, 1);
    assert_eq!(summary.items_upserted, 1); // 1 Episode (+ parent Series & Season containers)

    // Verify UserViews
    let (st, views) = h
        .json_req(
            Method::GET,
            &format!("/Users/{user_id}/Views"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(views["TotalRecordCount"], 1);
    assert_eq!(views["Items"][0]["Name"], "Shows");

    // Verify Series -> Seasons -> Episodes -> NextUp
    let (st, series_resp) = h
        .json_req(
            Method::GET,
            "/Items?IncludeItemTypes=Series",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let series_id = series_resp["Items"][0]["Id"].as_str().unwrap().to_string();
    assert_eq!(series_resp["Items"][0]["Name"], "The Boys");

    let (st, seasons) = h
        .json_req(
            Method::GET,
            &format!("/Shows/{series_id}/Seasons"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(seasons["TotalRecordCount"], 1);

    let (st, episodes) = h
        .json_req(
            Method::GET,
            &format!("/Shows/{series_id}/Episodes"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(episodes["TotalRecordCount"], 1);
    let ep_id = episodes["Items"][0]["Id"].as_str().unwrap().to_string();
    assert_eq!(episodes["Items"][0]["Name"], "One-Shots");
    assert_eq!(episodes["Items"][0]["IndexNumber"], 5);
    assert_eq!(episodes["Items"][0]["ParentIndexNumber"], 5);

    let (st, next_up) = h
        .json_req(
            Method::GET,
            &format!("/Shows/NextUp?UserId={user_id}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(next_up["TotalRecordCount"], 1);

    // Search, Filters, Genres, Studios, Persons
    let (st, hints) = h
        .json_req(
            Method::GET,
            "/Search/Hints?searchTerm=One-Shots",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hints["TotalRecordCount"].as_i64().unwrap() >= 1);

    let (st, genres) = h.json_req(Method::GET, "/Genres", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(genres["Items"][0]["Name"], "Action");

    let (st, studios) = h.json_req(Method::GET, "/Studios", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(studios["Items"][0]["Name"], "Prime Video");

    let (st, persons) = h.json_req(Method::GET, "/Persons", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(persons["Items"][0]["Name"], "Karl Urban");

    // PlaybackInfo (native FFmpeg probe metadata)
    let (st, pb) = h
        .json_req(
            Method::POST,
            &format!("/Items/{ep_id}/PlaybackInfo"),
            Some(&token),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let streams = pb["MediaSources"][0]["MediaStreams"].as_array().unwrap();
    assert!(streams.iter().any(|s| s["Type"] == "Video" && s["Codec"] == "h264"));
    assert!(streams.iter().any(|s| s["Type"] == "Audio" && s["Codec"] == "eac3"));
    let sub_idx = streams
        .iter()
        .find(|s| s["Type"] == "Subtitle")
        .expect("subtitle stream")["Index"]
        .as_i64()
        .unwrap();

    // Auto-generated Primary JPEG thumbnail via native FFmpeg
    let (st, headers, img_bytes) = h
        .send(
            Request::builder()
                .uri(format!("/Items/{ep_id}/Images/Primary"))
                .header("X-Emby-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(),
        "image/jpeg"
    );
    assert!(img_bytes.len() > 500);
    assert_eq!(&img_bytes[..3], &[0xFF, 0xD8, 0xFF]);

    // Direct stream with 206 Range request
    let (st, headers, range_bytes) = h
        .send(
            Request::builder()
                .uri(format!("/Videos/{ep_id}/stream?static=true"))
                .header("X-Emby-Token", &token)
                .header(header::RANGE, "bytes=0-1023")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::PARTIAL_CONTENT);
    assert_eq!(range_bytes.len(), 1024);
    assert!(headers.get(header::CONTENT_RANGE).is_some());

    // Native FFmpeg fMP4 remux/transcode HTTP stream -> probe returned MP4 bytes!
    let (st, headers, mp4_bytes) = h
        .send(
            Request::builder()
                .uri(format!("/Videos/{ep_id}/transcode.mp4?maxHeight=360"))
                .header("X-Emby-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(),
        "video/mp4"
    );
    assert!(mp4_bytes.len() > 2000, "transcoded mp4 too small");

    let probed_mp4 = h.tmp_dir.join("http_transcoded.mp4");
    std::fs::write(&probed_mp4, &mp4_bytes).unwrap();
    let probe = jf_media::probe_file(&probed_mp4)
        .await
        .expect("probe transcoded mp4");
    assert!(probe
        .streams
        .iter()
        .any(|s| s.stream_type == "Video" && s.codec.as_deref() == Some("h264")));
    assert!(probe
        .streams
        .iter()
        .any(|s| s.stream_type == "Audio" && s.codec.as_deref() == Some("aac")));

    // Native FFmpeg embedded subtitle extraction as WebVTT
    let (st, headers, vtt_bytes) = h
        .send(
            Request::builder()
                .uri(format!(
                    "/Videos/{ep_id}/{ep_id}/Subtitles/{sub_idx}/Stream.vtt"
                ))
                .header("X-Emby-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/vtt"));
    let vtt_text = String::from_utf8_lossy(&vtt_bytes);
    assert!(vtt_text.starts_with("WEBVTT"));
    assert!(vtt_text.contains("Hello from embedded subtitle!"));

    // HLS master playlist
    let (st, _, m3u8_bytes) = h
        .send(
            Request::builder()
                .uri(format!("/Videos/{ep_id}/master.m3u8"))
                .header("X-Emby-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let m3u8 = String::from_utf8_lossy(&m3u8_bytes);
    assert!(m3u8.contains("#EXTM3U"));
    assert!(m3u8.contains("main.m3u8"));

    // Playstate + Resume + Favorite + Played
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Sessions/Playing",
            Some(&token),
            Some(json!({ "ItemId": ep_id, "PositionTicks": 5_000_000 })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Sessions/Playing/Progress",
            Some(&token),
            Some(json!({ "ItemId": ep_id, "PositionTicks": 10_000_000, "IsPaused": false })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, resume) = h
        .json_req(
            Method::GET,
            &format!("/Users/{user_id}/Items/Resume"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(resume["TotalRecordCount"], 1);

    let (st, fav) = h
        .json_req(
            Method::POST,
            &format!("/Users/{user_id}/FavoriteItems/{ep_id}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fav["IsFavorite"], true);

    let (st, played) = h
        .json_req(
            Method::POST,
            &format!("/Users/{user_id}/PlayedItems/{ep_id}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(played["Played"], true);
}

#[tokio::test]
async fn playlists_collections_syncplay_livetv_dlna_plugins_and_tasks() {
    let h = TestHarness::new("extended").await;
    let (token, user_id) = h.complete_setup_and_login().await;

    // Playlists
    let (st, pl) = h
        .json_req(
            Method::POST,
            "/Playlists",
            Some(&token),
            Some(json!({ "Name": "Weekend Watchlist", "UserId": user_id, "Ids": [] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let pl_id = pl["Id"].as_str().unwrap().to_string();

    let (st, pl_items) = h
        .json_req(
            Method::GET,
            &format!("/Playlists/{pl_id}/Items"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pl_items["TotalRecordCount"], 0);

    // Collections
    let (st, col) = h
        .json_req(
            Method::POST,
            "/Collections?name=Sci-Fi",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(col["Id"].as_str().is_some());

    // SyncPlay
    let (st, group) = h
        .json_req(
            Method::POST,
            "/SyncPlay/New",
            Some(&token),
            Some(json!({ "GroupName": "Movie Night" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(group["GroupName"], "Movie Night");

    let (st, groups) = h
        .json_req(Method::GET, "/SyncPlay/List", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(groups.as_array().unwrap().len(), 1);

    let (st, _) = h
        .json_req(Method::POST, "/SyncPlay/Pause", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(Method::POST, "/SyncPlay/Leave", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Live TV (M3U tuner + channels + timers)
    let m3u_path = h.tmp_dir.join("channels.m3u");
    std::fs::write(
        &m3u_path,
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"ch1\" tvg-chno=\"101\",News HD\nhttp://example.invalid/live/ch1.m3u8\n",
    )
    .unwrap();

    let (st, _) = h
        .json_req(
            Method::POST,
            "/LiveTv/TunerHosts",
            Some(&token),
            Some(json!({
                "Type": "m3u",
                "Url": m3u_path.to_string_lossy(),
                "FriendlyName": "Local M3U"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, channels) = h
        .json_req(Method::GET, "/LiveTv/Channels", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(channels["TotalRecordCount"], 1);
    assert_eq!(channels["Items"][0]["Name"], "News HD");

    let ch_id = channels["Items"][0]["Id"].as_str().unwrap().to_string();
    let (st, _) = h
        .json_req(
            Method::POST,
            "/LiveTv/Timers",
            Some(&token),
            Some(json!({
                "ChannelId": ch_id,
                "Name": "Evening News",
                "StartDate": "2026-12-05T18:00:00Z",
                "EndDate": "2026-12-05T19:00:00Z"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, timers) = h
        .json_req(Method::GET, "/LiveTv/Timers", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(timers["TotalRecordCount"], 1);

    // DLNA (disabled by default -> 404; when enabled with real server_id -> 200)
    let dlna_app = build_router(h.state.clone().with_dlna_enabled(true));
    let real_sid = h.state.db.get_config("server_id").await.unwrap().unwrap();
    let resp = dlna_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/dlna/{real_sid}/description.xml"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let xml_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    assert!(String::from_utf8_lossy(&xml_bytes).contains("MediaServer:1"));

    let resp = dlna_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/dlna/{real_sid}/contentdirectory/control"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let soap_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    assert!(String::from_utf8_lossy(&soap_bytes).contains("BrowseResponse"));

    // Plugins discovery + lifecycle
    let plugins_dir = h.tmp_dir.join("plugins").join("sample-plugin");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::write(
        plugins_dir.join("plugin.json"),
        r#"{"id":"p1","name":"Sample Plugin","version":"1.0.0","description":"Test plugin"}"#,
    )
    .unwrap();
    let discovered = discover_plugins(&h.state.db, &h.tmp_dir.join("plugins"))
        .await
        .unwrap();
    assert_eq!(discovered, 1);

    let (st, plugins) = h
        .json_req(Method::GET, "/Plugins", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(plugins[0]["Name"], "Sample Plugin");

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Plugins/p1/1.0.0/Disable",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Plugins/p1/Configuration",
            Some(&token),
            Some(json!({ "enabledFeature": true })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, pcfg) = h
        .json_req(Method::GET, "/Plugins/p1/Configuration", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pcfg["enabledFeature"], true);

    // Scheduled Tasks
    let (st, tasks) = h
        .json_req(Method::GET, "/ScheduledTasks", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(tasks.as_array().unwrap().len() >= 2);
}

#[tokio::test]
async fn admin_dashboard_config_branding_storage_password_and_quick_connect_e2e() {
    let h = TestHarness::new("admin_dashboard").await;
    let (admin_token, admin_id) = h.complete_setup_and_login().await;

    // Create a non-admin user to verify permission checks
    let (st, user_val) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&admin_token),
            Some(json!({ "Name": "viewer", "Password": "pw1" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let viewer_id = user_val["Id"].as_str().unwrap().to_string();

    let (st, viewer_auth) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "viewer", "Pw": "pw1" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let viewer_token = viewer_auth["AccessToken"].as_str().unwrap().to_string();

    // Non-admin cannot call Restart / Shutdown / Storage
    let (st, _) = h
        .json_req(Method::POST, "/System/Restart", Some(&viewer_token), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .json_req(Method::POST, "/System/Shutdown", Some(&viewer_token), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin Restart & Shutdown return 204
    let (st, _) = h
        .json_req(Method::POST, "/System/Restart", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = h
        .json_req(Method::POST, "/System/Shutdown", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // System Storage Info returns all 7 paths
    let (st, storage) = h
        .json_req(Method::GET, "/System/Info/Storage", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    for key in [
        "CacheFolder",
        "ImageCacheFolder",
        "ProgramDataFolder",
        "LogFolder",
        "InternalMetadataFolder",
        "TranscodingTempFolder",
        "WebFolder",
    ] {
        assert!(
            storage[key]["Path"].as_str().is_some_and(|p| !p.is_empty()),
            "missing storage path for {key}"
        );
    }

    // Update & verify full Server Configuration (General, Metadata, Playback, NFO, Devices)
    let (st, _) = h
        .json_req(
            Method::POST,
            "/System/Configuration",
            Some(&admin_token),
            Some(json!({
                "ServerName": "Home Cinema Rust",
                "UICulture": "hu-HU",
                "CachePath": "/tmp/custom-cache",
                "MetadataPath": "/tmp/custom-meta",
                "QuickConnectAvailable": true,
                "LibraryScanFanoutConcurrency": "4",
                "ParallelImageEncodingLimit": "2",
                "PreferredMetadataLanguage": "hu",
                "MetadataCountryCode": "HU",
                "AdminConfig": {
                    "hwaccel": "Apple VideoToolbox",
                    "min_resume_pct": 7,
                    "max_resume_pct": 92,
                    "internet_bitrate_limit_mbps": "40",
                    "trickplay_image_interval": 5000,
                    "nfo_save_image_paths": true
                }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, cfg) = h
        .json_req(Method::GET, "/System/Configuration", Some(&admin_token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["ServerName"], "Home Cinema Rust");
    assert_eq!(cfg["UICulture"], "hu-HU");
    assert_eq!(cfg["CachePath"], "/tmp/custom-cache");
    assert_eq!(cfg["MetadataPath"], "/tmp/custom-meta");
    assert_eq!(cfg["QuickConnectAvailable"], true);
    assert_eq!(cfg["LibraryScanFanoutConcurrency"], "4");
    assert_eq!(cfg["ParallelImageEncodingLimit"], "2");
    assert_eq!(cfg["PreferredMetadataLanguage"], "hu");
    assert_eq!(cfg["MetadataCountryCode"], "HU");
    assert_eq!(cfg["AdminConfig"]["min_resume_pct"], 7);
    assert_eq!(cfg["AdminConfig"]["internet_bitrate_limit_mbps"], "40");

    // Branding configuration & CSS endpoint
    let (st, _) = h
        .json_req(
            Method::POST,
            "/System/Configuration/branding",
            Some(&admin_token),
            Some(json!({
                "SplashscreenEnabled": true,
                "LoginDisclaimer": "Authorized family members only",
                "CustomCss": ".jf-header { border-bottom: 1px solid #00a4dc; }"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, branding) = h
        .json_req(Method::GET, "/Branding/Configuration", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(branding["SplashscreenEnabled"], true);
    assert_eq!(branding["LoginDisclaimer"], "Authorized family members only");

    let req = Request::builder()
        .method(Method::GET)
        .uri("/Branding/Css")
        .body(Body::empty())
        .unwrap();
    let (st, _, css_bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&css_bytes).contains("#00a4dc"));

    // User password update: wrong current password rejected for non-admin
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{viewer_id}/Password"),
            Some(&viewer_token),
            Some(json!({ "CurrentPw": "wrong", "NewPw": "pw2", "ResetPassword": false })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Valid password update succeeds and new password authenticates
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{viewer_id}/Password"),
            Some(&viewer_token),
            Some(json!({ "CurrentPw": "pw1", "NewPw": "pw2", "ResetPassword": false })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "viewer", "Pw": "pw2" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Quick Connect Authorize: empty code rejected, valid code accepted
    let (st, _) = h
        .json_req(
            Method::POST,
            "/QuickConnect/Authorize?code=",
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, qc_res) = h
        .json_req(
            Method::POST,
            "/QuickConnect/Authorize?code=123456",
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(qc_res, true);

    // User DisplayPreferences persistence (Subtitles + full UserPreferences JSON)
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/DisplayPreferences/usersettings?userId={admin_id}&client=web"),
            Some(&admin_token),
            Some(json!({
                "CustomPrefs": {
                    "subtitleLanguagePreference": "hun",
                    "subtitleMode": "Always",
                    "jfUserPreferencesJson": "{\"theme\":\"Purple Haze\",\"skip_forward_secs\":15}"
                }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, prefs) = h
        .json_req(
            Method::GET,
            &format!("/DisplayPreferences/usersettings?userId={admin_id}&client=web"),
            Some(&admin_token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prefs["CustomPrefs"]["subtitleLanguagePreference"], "hun");
    assert_eq!(prefs["CustomPrefs"]["subtitleMode"], "Always");
}

fn mk_item_row(id: &str, library_id: &str, item_type: &str, name: &str) -> jf_db::ItemRow {
    jf_db::ItemRow {
        id: id.into(),
        parent_id: None,
        library_id: library_id.into(),
        item_type: item_type.into(),
        name: name.into(),
        sort_name: name.to_lowercase(),
        original_title: None,
        overview: None,
        path: None,
        container: None,
        production_year: None,
        premiere_date: None,
        index_number: None,
        parent_index_number: None,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: "[]".into(),
        genres_json: "[]".into(),
        studios_json: "[]".into(),
        people_json: "[]".into(),
        chapters_json: "[]".into(),
        community_rating: None,
        official_rating: None,
        runtime_ticks: None,
        media_streams_json: "[]".into(),
        size_bytes: None,
        date_created: "2026-01-01T00:00:00Z".into(),
        date_modified: "2026-01-01T00:00:00Z".into(),
    }
}

#[tokio::test]
async fn cross_season_episode_ordering_e2e() {
    let h = TestHarness::new("cross_season").await;
    let (token, _) = h.complete_setup_and_login().await;

    let lib = h
        .state
        .db
        .create_library("Shows", "tvshows", &["/media".to_string()])
        .await
        .unwrap();

    // Insert a Series with 2 Seasons and 4 Episodes out of order directly in DB
    let mut series = mk_item_row("series1", &lib.id, "Series", "Test Show");
    series.path = Some("/media/Test Show".into());
    h.state.db.upsert_item(&series).await.unwrap();

    for (sid, snum) in [("season1", 1), ("season2", 2)] {
        let mut s = mk_item_row(sid, &lib.id, "Season", &format!("Season {snum}"));
        s.parent_id = Some("series1".into());
        s.series_id = Some("series1".into());
        s.index_number = Some(snum);
        h.state.db.upsert_item(&s).await.unwrap();
    }

    let eps = [
        ("eps2e2", "season2", 2, 2, "S2 Finale"),
        ("eps1e2", "season1", 1, 2, "S1 Finale"),
        ("eps2e1", "season2", 2, 1, "S2 Premiere"),
        ("eps1e1", "season1", 1, 1, "Pilot"),
    ];
    for (eid, sid, snum, epnum, name) in eps {
        let mut e = mk_item_row(eid, &lib.id, "Episode", name);
        e.parent_id = Some(sid.into());
        e.season_id = Some(sid.into());
        e.series_id = Some("series1".into());
        e.series_name = Some("Test Show".into());
        e.parent_index_number = Some(snum);
        e.index_number = Some(epnum);
        h.state.db.upsert_item(&e).await.unwrap();
    }

    let (st, res) = h
        .json_req(
            Method::GET,
            "/Shows/series1/Episodes",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<&str> = res["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["eps1e1", "eps1e2", "eps2e1", "eps2e2"]);
}

#[tokio::test]
async fn image_etag_304_and_invalidation_on_change_e2e() {
    let h = TestHarness::new("image_etag").await;
    let (token, user_id) = h.complete_setup_and_login().await;

    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &["/media".to_string()])
        .await
        .unwrap();
    let movie = mk_item_row("movie1", &lib.id, "Movie", "ETag Movie");
    h.state.db.upsert_item(&movie).await.unwrap();

    let img_path = h.tmp_dir.join("poster.jpg");
    std::fs::write(&img_path, b"fake-jpeg-v1").unwrap();
    h.state
        .db
        .upsert_item_image("movie1", "Primary", &img_path.to_string_lossy())
        .await
        .unwrap();

    // Item DTO exposes Primary ImageTag
    let (st, dto1) = h
        .json_req(
            Method::GET,
            &format!("/Users/{user_id}/Items/movie1"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let tag1 = dto1["ImageTags"]["Primary"].as_str().unwrap().to_string();
    assert!(!tag1.is_empty());

    // Untargeted image request returns 200 + ETag + no-cache
    let req = Request::builder()
        .method(Method::GET)
        .uri("/Items/movie1/Images/Primary")
        .header("X-Emby-Token", &token)
        .body(Body::empty())
        .unwrap();
    let (st, hdrs1, body1) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body1, b"fake-jpeg-v1");
    let etag1 = hdrs1.get(header::ETAG).unwrap().to_str().unwrap().to_string();
    assert_eq!(
        hdrs1.get(header::CACHE_CONTROL).unwrap().to_str().unwrap(),
        "public, no-cache"
    );

    // Matching If-None-Match returns 304 Not Modified with empty body
    let req_304 = Request::builder()
        .method(Method::GET)
        .uri("/Items/movie1/Images/Primary")
        .header("X-Emby-Token", &token)
        .header(header::IF_NONE_MATCH, &etag1)
        .body(Body::empty())
        .unwrap();
    let (st, hdrs_304, body_304) = h.send(req_304).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body_304.is_empty());
    assert_eq!(hdrs_304.get(header::ETAG).unwrap().to_str().unwrap(), etag1);

    // Tagged request gets immutable long-lived Cache-Control
    let req_tagged = Request::builder()
        .method(Method::GET)
        .uri(format!("/Items/movie1/Images/Primary?tag={tag1}"))
        .header("X-Emby-Token", &token)
        .body(Body::empty())
        .unwrap();
    let (st, hdrs_tagged, _) = h.send(req_tagged).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs_tagged
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap(),
        "public, max-age=31536000, immutable"
    );

    // Replace image at the exact same path -> new ETag, 200 OK even with old If-None-Match, new ImageTag
    std::fs::write(&img_path, b"fake-jpeg-v2-updated-content").unwrap();
    let req_updated = Request::builder()
        .method(Method::GET)
        .uri("/Items/movie1/Images/Primary")
        .header("X-Emby-Token", &token)
        .header(header::IF_NONE_MATCH, &etag1)
        .body(Body::empty())
        .unwrap();
    let (st, hdrs2, body2) = h.send(req_updated).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body2, b"fake-jpeg-v2-updated-content");
    let etag2 = hdrs2.get(header::ETAG).unwrap().to_str().unwrap().to_string();
    assert_ne!(etag1, etag2);

    let (st, dto2) = h
        .json_req(
            Method::GET,
            &format!("/Users/{user_id}/Items/movie1"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let tag2 = dto2["ImageTags"]["Primary"].as_str().unwrap().to_string();
    assert_ne!(tag1, tag2);
}

#[tokio::test]
async fn media_volume_directory_browser_and_readonly_isolation_e2e() {
    let base = std::env::temp_dir().join(format!(
        "jf_e2e_media_vol_{}",
        uuid::Uuid::new_v4().simple()
    ));
    let app_data = base.join("app_data");
    let media_dir = base.join("media");
    let movies_dir = media_dir.join("movies");
    let shows_dir = media_dir.join("tvshows");
    let nested_show = shows_dir.join("The Boys");
    std::fs::create_dir_all(&app_data).unwrap();
    std::fs::create_dir_all(&movies_dir).unwrap();
    std::fs::create_dir_all(&nested_show).unwrap();

    let db = jf_db::connect_in_memory().await.unwrap();
    let state = AppState::new(db, app_data.clone()).with_media_dir(media_dir.clone());
    let app = build_router(state.clone());
    let h = TestHarness {
        app,
        state,
        tmp_dir: base.clone(),
    };
    let (token, _) = h.complete_setup_and_login().await;

    // 1. GET /Environment/Drives lists media_dir root + top-level subfolders (movies, tvshows)
    let (st, drives) = h
        .json_req(Method::GET, "/Environment/Drives", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let drive_paths: Vec<String> = drives
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["Path"].as_str().unwrap().to_string())
        .collect();
    let canon_media = std::fs::canonicalize(&media_dir).unwrap();
    let canon_movies = std::fs::canonicalize(&movies_dir).unwrap();
    let canon_shows = std::fs::canonicalize(&shows_dir).unwrap();
    assert!(drive_paths.contains(&canon_media.to_string_lossy().to_string()));
    assert!(drive_paths.contains(&canon_movies.to_string_lossy().to_string()));
    assert!(drive_paths.contains(&canon_shows.to_string_lossy().to_string()));

    // 2. GET /Environment/DirectoryContents drills into tvshows -> finds "The Boys"
    let shows_qs = canon_shows.to_string_lossy().replace(' ', "%20");
    let (st, contents) = h
        .json_req(
            Method::GET,
            &format!("/Environment/DirectoryContents?path={shows_qs}&includeDirectories=true"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(contents[0]["Name"], "The Boys");

    // 3. GET /Environment/ParentPath returns media_dir for tvshows, and null at media_dir root
    let (st, parent) = h
        .json_req(
            Method::GET,
            &format!("/Environment/ParentPath?path={shows_qs}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(parent.as_str(), Some(canon_media.to_string_lossy().as_ref()));

    let media_qs = canon_media.to_string_lossy().replace(' ', "%20");
    let (st, root_parent) = h
        .json_req(
            Method::GET,
            &format!("/Environment/ParentPath?path={media_qs}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(root_parent.is_null());

    // 4. Attempting to browse outside media_dir (e.g. app_data) is rejected with 403 Forbidden
    let app_qs = std::fs::canonicalize(&app_data)
        .unwrap()
        .to_string_lossy()
        .to_string();
    let (st, _) = h
        .json_req(
            Method::GET,
            &format!("/Environment/DirectoryContents?path={app_qs}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 5. Verify nothing was written inside media_dir (strictly read-only!)
    let media_entries: Vec<_> = std::fs::read_dir(&media_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(media_entries.len(), 2);
}

fn write_test_bmp(path: &std::path::Path, w: u32, h: u32) {
    let row_stride = (w * 3).div_ceil(4) * 4;
    let pixel_bytes = row_stride * h;
    let file_size = 54 + pixel_bytes;
    let mut buf = Vec::with_capacity(file_size as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(h as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&pixel_bytes.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.resize(file_size as usize, 0x64);
    std::fs::write(path, buf).unwrap();
}

#[tokio::test]
async fn image_resize_and_disk_cache_e2e() {
    let h = TestHarness::new("img_resize").await;
    let (img_tok, _) = h.complete_setup_and_login().await;

    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &["/media".to_string()])
        .await
        .unwrap();
    let movie = mk_item_row("movresize1", &lib.id, "Movie", "Big Poster");
    h.state.db.upsert_item(&movie).await.unwrap();

    // Create a large 1200x800 BMP poster
    let src_path = h.tmp_dir.join("big_poster.bmp");
    write_test_bmp(&src_path, 1200, 800);
    let orig_len = std::fs::metadata(&src_path).unwrap().len() as usize;
    h.state
        .db
        .upsert_item_image("movresize1", "Primary", &src_path.to_string_lossy())
        .await
        .unwrap();

    // Request downscaled 300px-wide JPEG
    let req1 = Request::builder()
        .method(Method::GET)
        .uri("/Items/movresize1/Images/Primary?maxWidth=300&quality=85")
        .header("X-Emby-Token", &img_tok)
        .body(Body::empty())
        .unwrap();
    let (st, hdrs1, body1) = h.send(req1).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs1.get(header::CONTENT_TYPE).unwrap().to_str().unwrap(),
        "image/jpeg"
    );
    assert!(body1.starts_with(&[0xFF, 0xD8]), "expected JPEG output");
    assert!(
        body1.len() < orig_len / 10,
        "downscaled JPEG ({} bytes) should be much smaller than original ({} bytes)",
        body1.len(),
        orig_len
    );
    let etag1 = hdrs1.get(header::ETAG).unwrap().to_str().unwrap().to_string();

    // Confirm downscaled variant is cached on disk in app_data/cache/images/
    let cache_dir = h.tmp_dir.join("cache").join("images");
    let cached_files: Vec<_> = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(cached_files.len(), 1);

    // Second request with If-None-Match returns 304 Not Modified from cache
    let req2 = Request::builder()
        .method(Method::GET)
        .uri("/Items/movresize1/Images/Primary?maxWidth=300&quality=85")
        .header("X-Emby-Token", &img_tok)
        .header(header::IF_NONE_MATCH, &etag1)
        .body(Body::empty())
        .unwrap();
    let (st, _, body2) = h.send(req2).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body2.is_empty());
}

#[tokio::test]
async fn security_hardening_e2e() {
    let media_dir = std::env::temp_dir().join(format!("jf-sec-media-{}", jf_db::new_id()));
    std::fs::create_dir_all(media_dir.join("movies")).unwrap();
    let h = TestHarness::new_with_media("sec_hardening", media_dir.clone()).await;
    let (admin_tok, _admin_id) = h.complete_setup_and_login().await;

    // 1. Security headers present on responses (M-2)
    let (st, hdrs, _) = h
        .send(
            Request::builder()
                .uri("/System/Info/Public")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-content-type-options").unwrap().to_str().unwrap(),
        "nosniff"
    );
    assert_eq!(
        hdrs.get("x-frame-options").unwrap().to_str().unwrap(),
        "SAMEORIGIN"
    );
    assert_eq!(
        hdrs.get("referrer-policy").unwrap().to_str().unwrap(),
        "no-referrer"
    );

    // 2. C-1 & H-1: Unauthenticated HLS & subtitle endpoints return 401; path traversal in play_session_id returns 400
    let (st, _, _) = h
        .send(
            Request::builder()
                .uri("/Videos/abc123/hls/sess1/main.m3u8")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _, _) = h
        .send(
            Request::builder()
                .uri("/Videos/abc123/abc123/Subtitles/0/Stream.vtt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = h
        .json_req(
            Method::GET,
            "/Videos/abc123/hls/..%2F..%2Fetc/passwd",
            Some(&admin_tok),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. C-2: DLNA disabled by default (404); when enabled, rejects malicious XML/XSS & wrong server_id and adds sandbox CSP
    let (st, _, _) = h
        .send(
            Request::builder()
                .uri("/dlna/bad%3Cscript%3E/description.xml")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let dlna_app = build_router(h.state.clone().with_dlna_enabled(true));
    let real_sid = h.state.db.get_config("server_id").await.unwrap().unwrap();
    let dlna_resp = dlna_app
        .oneshot(
            Request::builder()
                .uri(format!("/dlna/{real_sid}/description.xml"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dlna_resp.status(), StatusCode::OK);
    assert_eq!(
        dlna_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap(),
        "default-src 'none'; sandbox"
    );

    // 4. C-3: Library creation & LiveTV local M3U tuner reject paths outside media_dir
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Library/VirtualFolders?name=Escape&collectionType=movies&refreshLibrary=false",
            Some(&admin_tok),
            Some(json!({ "LibraryOptions": { "PathInfos": [{ "Path": "/etc" }] } })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/LiveTv/TunerHosts",
            Some(&admin_tok),
            Some(json!({ "Type": "m3u", "Url": "/etc/passwd", "FriendlyName": "Bad" })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 5. H-2 & H-3: SSRF loopback blocked on set_item_image_url; invalid image_type rejected
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Items/abcdef0123456789/Images/Primary/Url",
            Some(&admin_tok),
            Some(json!({ "Url": "http://127.0.0.1:8096/health" })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = h
        .json_req(
            Method::POST,
            "/Items/abcdef0123456789/Images/..%2Fevil/Url",
            Some(&admin_tok),
            Some(json!({ "Url": "https://example.com/a.jpg" })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. H-4 & M-1: Non-admin user cannot reset password without admin, cannot read /System/Configuration or /Users,
    // and password change revokes other active sessions
    let (st, user_json) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&admin_tok),
            Some(json!({ "Name": "alice", "Password": "secret1" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_id = user_json["Id"].as_str().unwrap().to_string();

    let (st, auth1) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "alice", "Pw": "secret1" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_tok1 = auth1["AccessToken"].as_str().unwrap().to_string();

    let (st, auth2) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "alice", "Pw": "secret1" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_tok2 = auth2["AccessToken"].as_str().unwrap().to_string();

    // Non-admin blocked from admin endpoints
    let (st, _) = h
        .json_req(Method::GET, "/System/Configuration", Some(&alice_tok1), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .json_req(Method::GET, "/Users", Some(&alice_tok1), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Non-admin blocked from resetPassword=true bypass
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{alice_id}/Password"),
            Some(&alice_tok1),
            Some(json!({ "ResetPassword": true })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Valid password change revokes other session (alice_tok2) while keeping current session (alice_tok1)
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{alice_id}/Password"),
            Some(&alice_tok1),
            Some(json!({ "CurrentPw": "secret1", "NewPw": "secret2" })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(Method::GET, "/Users/Me", Some(&alice_tok1), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h
        .json_req(Method::GET, "/Users/Me", Some(&alice_tok2), None)
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let _ = std::fs::remove_dir_all(&media_dir);
}

#[tokio::test]
async fn safari_and_ios_hls_api_key_chain_and_byte_ranges_e2e() {
    let h = TestHarness::new("safari_hls_chain").await;
    let (token, _) = h.complete_setup_and_login().await;

    let media_dir = h.tmp_dir.join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    let mkv_path = media_dir.join("Safari Test (2024).mkv");
    let st = std::process::Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=3:size=640x360:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=3:sample_rate=48000",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "eac3",
        ])
        .arg(&mkv_path)
        .status()
        .expect("generate mkv");
    assert!(st.success());

    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media_dir.to_string_lossy().to_string()])
        .await
        .unwrap();
    let probed = jf_media::probe_file(&mkv_path).await.unwrap();
    let mut item = mk_item_row("safari1", &lib.id, "Movie", "Safari Test");
    item.path = Some(mkv_path.to_string_lossy().to_string());
    item.container = probed.container;
    item.runtime_ticks = probed.runtime_ticks;
    item.media_streams_json = serde_json::to_string(&probed.streams).unwrap();
    h.state.db.upsert_item(&item).await.unwrap();

    // 1. AVPlayer requests master.m3u8 with ?api_key=... and NO Authorization header
    let req_master = Request::builder()
        .method(Method::GET)
        .uri(format!("/Videos/safari1/master.m3u8?api_key={token}&playSessionId=hls-safari-1"))
        .body(Body::empty())
        .unwrap();
    let (st, hdrs, body) = h.send(req_master).await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("application/vnd.apple.mpegurl"));
    let master_text = String::from_utf8(body).unwrap();
    assert!(master_text.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
    assert!(master_text.contains("RESOLUTION=640x360"));
    let child_url = master_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .expect("child playlist URI missing")
        .to_string();
    assert!(
        child_url.contains(&format!("api_key={token}")),
        "master.m3u8 must forward api_key to main.m3u8, got: {child_url}"
    );

    // 2. AVPlayer follows child playlist URI with NO Authorization header
    let req_main = Request::builder()
        .method(Method::GET)
        .uri(&child_url)
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = h.send(req_main).await;
    assert_eq!(st, StatusCode::OK);
    let main_text = String::from_utf8(body).unwrap();
    let seg_uri = main_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .expect("segment URI missing")
        .to_string();
    assert!(
        seg_uri.contains(&format!("?api_key={token}")),
        "main.m3u8 must append api_key to every .ts segment, got: {seg_uri}"
    );

    // 3. AVPlayer fetches .ts segment with Range header and NO Authorization header
    let seg_path = format!("/Videos/safari1/hls/hls-safari-1/{seg_uri}");
    let req_seg = Request::builder()
        .method(Method::GET)
        .uri(&seg_path)
        .header(header::RANGE, "bytes=0-187")
        .body(Body::empty())
        .unwrap();
    let (st, hdrs, body) = h.send(req_seg).await;
    assert_eq!(st, StatusCode::PARTIAL_CONTENT);
    assert_eq!(hdrs.get(header::CONTENT_TYPE).unwrap(), "video/mp2t");
    assert_eq!(hdrs.get(header::ACCEPT_RANGES).unwrap(), "bytes");
    assert_eq!(hdrs.get(header::CONTENT_LENGTH).unwrap(), "188");
    assert_eq!(hdrs.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), "*");
    assert_eq!(body.len(), 188);
    assert_eq!(body[0], 0x47, "first byte of MPEG-TS packet must be 0x47 sync byte");

    // 4. Active encoding cleanup endpoint succeeds
    let req_stop = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/Videos/ActiveEncodings?playSessionId=hls-safari-1&api_key={token}"))
        .body(Body::empty())
        .unwrap();
    let (st, _, _) = h.send(req_stop).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}
