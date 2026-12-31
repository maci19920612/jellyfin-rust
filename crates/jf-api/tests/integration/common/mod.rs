#![allow(dead_code)]

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use jf_api::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

pub mod test_plugin;

pub struct TestHarness {
    pub app: Router,
    pub state: AppState,
    pub tmp_dir: PathBuf,
}

impl TestHarness {
    pub async fn new(name: &str) -> Self {
        jf_media::ensure_ffmpeg_init();
        let tmp_dir = std::env::temp_dir().join(format!(
            "jf_e2e_{}_{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db = jf_db::connect_in_memory().await.expect("in-memory db");
        let secret = jf_auth::stream_token::load_or_create_secret(&db)
            .await
            .expect("stream token secret");
        let state = AppState::new(db, tmp_dir.clone()).with_stream_token_secret(secret);
        let app = build_router(state.clone());
        Self {
            app,
            state,
            tmp_dir,
        }
    }

    /// Harness whose server was started with a setup token (wizard not complete).
    pub async fn new_with_setup_token(name: &str, token: &str) -> Self {
        let mut h = Self::new(name).await;
        h.state = h.state.clone().with_setup_token(Some(token.to_string()));
        h.app = build_router(h.state.clone());
        h
    }

    pub async fn new_with_media(name: &str, media_dir: PathBuf) -> Self {
        jf_media::ensure_ffmpeg_init();
        let tmp_dir = std::env::temp_dir().join(format!(
            "jf_e2e_{}_{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db = jf_db::connect_in_memory().await.expect("in-memory db");
        let secret = jf_auth::stream_token::load_or_create_secret(&db)
            .await
            .expect("stream token secret");
        let state = AppState::new(db, tmp_dir.clone())
            .with_media_dir(media_dir)
            .with_stream_token_secret(secret);
        let app = build_router(state.clone());
        Self {
            app,
            state,
            tmp_dir,
        }
    }

    pub async fn send(&self, req: Request<Body>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        self.send_inner(req, None).await
    }

    /// Sends a request as if it came from `ip` (overrides any existing ConnectInfo).
    pub async fn send_from(
        &self,
        req: Request<Body>,
        ip: IpAddr,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        self.send_inner(req, Some(ip)).await
    }

    async fn send_inner(
        &self,
        mut req: Request<Body>,
        ip: Option<IpAddr>,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        if let Some(ip) = ip {
            req.extensions_mut()
                .insert(ConnectInfo(SocketAddr::new(ip, 40000)));
        } else if req.extensions().get::<ConnectInfo<SocketAddr>>().is_none() {
            req.extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
        }
        let resp = self.app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 32 * 1024 * 1024)
            .await
            .expect("read body")
            .to_vec();
        (status, headers, bytes)
    }

    pub async fn json_req(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.json_req_inner(method, uri, token, body, None).await
    }

    pub async fn json_req_from(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
        ip: IpAddr,
    ) -> (StatusCode, Value) {
        self.json_req_inner(method, uri, token, body, Some(ip)).await
    }

    async fn json_req_inner(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
        ip: Option<IpAddr>,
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
        let (status, _, bytes) = self.send_inner(req, ip).await;
        let val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
        };
        (status, val)
    }

    pub async fn complete_setup_and_login(&self) -> (String, String) {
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

/// A new directory under the system temp dir, removed with its contents when dropped. Holds
/// what a test keeps outside the harness's data dir, such as a media dir.
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "jf_scratch_{}_{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The ffmpeg command line tool: Homebrew's on macOS, otherwise the one on PATH.
pub fn ffmpeg_bin() -> &'static str {
    if std::path::Path::new("/opt/homebrew/bin/ffmpeg").exists() {
        "/opt/homebrew/bin/ffmpeg"
    } else {
        "ffmpeg"
    }
}

/// A short MKV with a video, a 5.1 audio and a subtitle track. Encoded once per test process;
/// every caller gets a file of its own with those bytes. False where FFmpeg can't make it.
pub fn generate_mkv_fixture(out_path: &std::path::Path) -> bool {
    static FIXTURE: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let bytes = FIXTURE.get_or_init(|| encode_mkv_fixture(out_path).then(|| std::fs::read(out_path).unwrap()));
    bytes.as_ref().is_some_and(|bytes| std::fs::write(out_path, bytes).is_ok())
}

fn encode_mkv_fixture(out_path: &std::path::Path) -> bool {
    let srt_path = out_path.with_extension("tmp.srt");
    let _ = std::fs::write(
        &srt_path,
        "1\n00:00:00,100 --> 00:00:02,000\nHello from embedded subtitle!\n",
    );
    let status = Command::new(ffmpeg_bin())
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

pub fn mk_item_row(id: &str, library_id: &str, item_type: &str, name: &str) -> jf_db::ItemRow {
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
        ..Default::default()
    }
}

pub fn write_test_bmp(path: &std::path::Path, w: u32, h: u32) {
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
