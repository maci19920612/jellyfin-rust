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
    assert_eq!(st, StatusCode::FORBIDDEN);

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

    // DLNA
    let (st, _, xml_bytes) = h
        .send(
            Request::builder()
                .uri("/dlna/server-123/description.xml")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&xml_bytes).contains("MediaServer:1"));

    let (st, _, soap_bytes) = h
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/dlna/server-123/contentdirectory/control")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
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
