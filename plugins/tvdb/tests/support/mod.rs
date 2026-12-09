//! A fake TheTVDB v4 API on 127.0.0.1 for tests: serves the JSON files in `tests/fixtures`,
//! records every request and can be told to fail.
#![allow(dead_code)]

pub mod plugin;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Value};

/// The API key the fake accepts.
pub const API_KEY: &str = "fake-key";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub body: Option<Value>,
    pub auth: Option<String>,
}

#[derive(Default)]
struct FakeState {
    requests: Vec<Recorded>,
    token_seq: u32,
    valid_token: Option<String>,
    failures: VecDeque<u16>,
    page_size: usize,
}

pub struct FakeTvdb {
    port: u16,
    state: Arc<Mutex<FakeState>>,
}

impl FakeTvdb {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v4", self.port)
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }

    /// Requests to `path` (without `/v4`), such as `/search`.
    pub fn count(&self, path: &str) -> usize {
        self.state.lock().unwrap().requests.iter().filter(|r| r.path == path).count()
    }

    /// The next request other than `/login` gets `status` (429 comes with `Retry-After: 1`).
    pub fn fail_next(&self, status: u16) {
        self.state.lock().unwrap().failures.push_back(status);
    }

    /// The current token stops working, as when it expires.
    pub fn expire_token(&self) {
        self.state.lock().unwrap().valid_token = None;
    }

    /// Items per page for paged endpoints (default 500).
    pub fn set_page_size(&self, n: usize) {
        self.state.lock().unwrap().page_size = n;
    }
}

pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture(name: &str) -> Option<Value> {
    let raw = std::fs::read_to_string(fixtures_dir().join(format!("{name}.json"))).ok()?;
    Some(serde_json::from_str(&raw).expect("fixture is JSON"))
}

pub async fn fake_tvdb() -> FakeTvdb {
    let state = Arc::new(Mutex::new(FakeState { page_size: 500, ..Default::default() }));
    let app = Router::new().fallback(handle).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    FakeTvdb { port, state }
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({ "status": "failure", "message": message, "data": null }))).into_response()
}

fn success(data: Value, next: Option<String>) -> Response {
    axum::Json(json!({ "status": "success", "data": data, "links": { "next": next } })).into_response()
}

fn page(items: Vec<Value>, query: &HashMap<String, String>, size: usize) -> (Vec<Value>, Option<String>) {
    let page: usize = query.get("page").and_then(|p| p.parse().ok()).unwrap_or(0);
    let start = page * size;
    let next = (start + size < items.len()).then(|| format!("page={}", page + 1));
    (items.into_iter().skip(start).take(size).collect(), next)
}

async fn handle(State(state): State<Arc<Mutex<FakeState>>>, headers: HeaderMap, req: Request) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().trim_start_matches("/v4").to_string();
    let query: HashMap<String, String> = req
        .uri()
        .query()
        .map(|q| {
            q.split('&')
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k.to_string(), urlencoding_decode(v)))
                .collect()
        })
        .unwrap_or_default();
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body: Bytes = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
    let body: Option<Value> = serde_json::from_slice(&body).ok();
    let mut st = state.lock().unwrap();
    st.requests.push(Recorded { method: method.clone(), path: path.clone(), query: query.clone(), body: body.clone(), auth: auth.clone() });

    if path == "/login" {
        let key = body.as_ref().and_then(|b| b["apikey"].as_str()).unwrap_or_default();
        if key != API_KEY {
            return failure(StatusCode::UNAUTHORIZED, "Unauthorized");
        }
        st.token_seq += 1;
        let token = format!("token-{}", st.token_seq);
        st.valid_token = Some(token.clone());
        return success(json!({ "token": token }), None);
    }
    let expected = st.valid_token.as_ref().map(|t| format!("Bearer {t}"));
    if expected.is_none() || auth != expected {
        return failure(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    if let Some(status) = st.failures.pop_front() {
        let mut resp = failure(StatusCode::from_u16(status).unwrap(), "injected failure");
        if status == 429 {
            resp.headers_mut().insert("retry-after", "1".parse().unwrap());
        }
        return resp;
    }
    let size = st.page_size;
    drop(st);

    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match parts.as_slice() {
        ["search"] => {
            let wanted = query.get("query").map(|q| q.to_lowercase()).unwrap_or_default();
            let kind = query.get("type").cloned();
            let limit: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
            let all = fixture("search").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let found: Vec<Value> = all
                .into_iter()
                .filter(|e| kind.as_deref().is_none_or(|k| e["type"] == k))
                .filter(|e| {
                    let names = std::iter::once(e["name"].clone())
                        .chain(e["translations"].as_object().into_iter().flat_map(|t| t.values().cloned()));
                    names.filter_map(|n| n.as_str().map(str::to_lowercase)).any(|n| n.contains(&wanted))
                })
                .take(limit)
                .collect();
            success(Value::Array(found), None)
        }
        ["series", id, "episodes", season_type, lang] => {
            let Some(mut data) = fixture(&format!("series_{id}_episodes_{season_type}_{lang}")) else {
                return failure(StatusCode::NOT_FOUND, "NotFound");
            };
            let episodes = data["episodes"].as_array().cloned().unwrap_or_default();
            let (items, next) = page(episodes, &query, size);
            data["episodes"] = Value::Array(items);
            success(data, next)
        }
        ["series", id, "episodes", season_type] => {
            let Some(mut data) = fixture(&format!("series_{id}_episodes_{season_type}")) else {
                return failure(StatusCode::NOT_FOUND, "NotFound");
            };
            let episodes = data["episodes"].as_array().cloned().unwrap_or_default();
            let int = |k: &str| query.get(k).and_then(|v| v.parse::<i64>().ok());
            let filtered: Vec<Value> = episodes
                .into_iter()
                .filter(|e| int("season").is_none_or(|s| e["seasonNumber"] == s))
                .filter(|e| int("episodeNumber").is_none_or(|n| e["number"] == n))
                .filter(|e| query.get("airDate").is_none_or(|d| e["aired"] == d.as_str()))
                .collect();
            let (items, next) = page(filtered, &query, size);
            data["episodes"] = Value::Array(items);
            success(data, next)
        }
        ["updates"] => {
            let all = fixture("updates").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let filtered: Vec<Value> = all
                .into_iter()
                .filter(|u| query.get("type").is_none_or(|t| u["entityType"] == t.as_str()))
                .filter(|u| query.get("action").is_none_or(|a| u["method"] == a.as_str()))
                .collect();
            let (items, next) = page(filtered, &query, size);
            success(Value::Array(items), next)
        }
        _ => {
            let name = parts.join("_");
            match fixture(&name) {
                Some(data) => success(data, None),
                None => failure(StatusCode::NOT_FOUND, "NotFound"),
            }
        }
    }
}

fn urlencoding_decode(s: &str) -> String {
    let bytes = s.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
