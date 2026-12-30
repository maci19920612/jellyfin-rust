use std::cell::RefCell;
use std::collections::HashMap;

use gloo_net::http::Request;
use gloo_storage::{LocalStorage, Storage};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::models::*;

const AUTH_STORAGE_KEY: &str = "jf_rust_session_v1";
const SUB_PREFS_STORAGE_KEY: &str = "jf_rust_sub_prefs_v1";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct SubtitlePrefs {
    pub language: String,
    pub mode: String,
}

impl Default for SubtitlePrefs {
    fn default() -> Self {
        Self {
            language: String::new(),
            mode: "Default".to_string(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn load_subtitle_prefs() -> SubtitlePrefs {
    LocalStorage::get(SUB_PREFS_STORAGE_KEY).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_subtitle_prefs() -> SubtitlePrefs {
    SubtitlePrefs::default()
}

pub fn save_subtitle_prefs_local(prefs: &SubtitlePrefs) {
    let _ = LocalStorage::set(SUB_PREFS_STORAGE_KEY, prefs);
}

fn lang_matches(stream_lang: &str, pref: &str) -> bool {
    let a = stream_lang.trim().to_ascii_lowercase();
    let b = pref.trim().to_ascii_lowercase();
    if a == b {
        return true;
    }
    let groups: &[&[&str]] = &[
        &["eng", "en"],
        &["hun", "hu"],
        &["ger", "deu", "de"],
        &["fre", "fra", "fr"],
        &["spa", "es"],
        &["ita", "it"],
        &["por", "pt"],
        &["rus", "ru"],
        &["jpn", "ja"],
        &["kor", "ko"],
        &["chi", "zho", "zh"],
        &["ara", "ar"],
        &["pol", "pl"],
        &["dut", "nld", "nl"],
        &["swe", "sv"],
        &["nor", "nob", "no"],
        &["dan", "da"],
        &["fin", "fi"],
        &["cze", "ces", "cs"],
        &["tur", "tr"],
        &["ukr", "uk"],
        &["rum", "ron", "ro"],
    ];
    groups
        .iter()
        .any(|g| g.contains(&a.as_str()) && g.contains(&b.as_str()))
}

pub fn select_default_subtitle(streams: &[MediaStreamDto], prefs: &SubtitlePrefs) -> Option<i32> {
    if prefs.mode == "None" {
        return None;
    }
    let subs: Vec<&MediaStreamDto> = streams
        .iter()
        .filter(|s| s.stream_type == "Subtitle")
        .collect();
    if subs.is_empty() {
        return None;
    }
    if prefs.mode == "OnlyForced" {
        if !prefs.language.is_empty()
            && let Some(s) = subs.iter().find(|s| {
                s.is_forced
                    && s.language
                        .as_deref()
                        .map(|l| lang_matches(l, &prefs.language))
                        .unwrap_or(false)
            })
        {
            return Some(s.index);
        }
        return subs.iter().find(|s| s.is_forced).map(|s| s.index);
    }
    if !prefs.language.is_empty() {
        if let Some(s) = subs.iter().find(|s| {
            !s.is_forced
                && s.language
                    .as_deref()
                    .map(|l| lang_matches(l, &prefs.language))
                    .unwrap_or(false)
        }) {
            return Some(s.index);
        }
        if let Some(s) = subs.iter().find(|s| {
            s.language
                .as_deref()
                .map(|l| lang_matches(l, &prefs.language))
                .unwrap_or(false)
        }) {
            return Some(s.index);
        }
    }
    if prefs.mode == "Always" {
        return subs
            .iter()
            .find(|s| s.is_default)
            .or_else(|| subs.first())
            .map(|s| s.index);
    }
    None
}

pub fn load_session() -> Option<SessionAuth> {
    LocalStorage::get(AUTH_STORAGE_KEY).ok()
}

pub fn save_session(s: &SessionAuth) {
    let _ = LocalStorage::set(AUTH_STORAGE_KEY, s);
}

pub const AUTH_EXPIRED_EVENT: &str = "jf-auth-expired";

pub fn clear_session() {
    LocalStorage::delete(AUTH_STORAGE_KEY);
    ITEM_STREAM_TOKENS.with(|cache| cache.borrow_mut().clear());
}

pub(crate) fn handle_http_status(status: u16, had_token: bool) {
    if status == 401 && had_token {
        clear_session();
        #[cfg(target_arch = "wasm32")]
        if let Ok(ev) = web_sys::Event::new(AUTH_EXPIRED_EVENT) {
            let _ = gloo_utils::window().dispatch_event(&ev);
        }
    }
}

/// The browser and system for a user to know this device by, as "Chrome on macOS": other devices
/// name it to them. Without a version, which would change with every update.
fn device_name(user_agent: &str) -> String {
    let first = |names: &[(&str, &'static str)]| {
        names.iter().find(|(part, _)| user_agent.contains(part)).map(|(_, name)| *name)
    };
    // Browsers also name those they descend from, so the order counts.
    let browser = first(&[
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("Chromium/", "Chromium"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
    ])
    .unwrap_or("Browser");
    let system = first(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("CrOS", "ChromeOS"),
        ("Windows", "Windows"),
        ("Mac OS X", "macOS"),
        ("Linux", "Linux"),
    ]);
    match system {
        Some(system) => format!("{browser} on {system}"),
        None => browser.to_string(),
    }
}

thread_local! {
    static DEVICE_NAME: String = device_name(&user_agent());
}

#[cfg(target_arch = "wasm32")]
fn user_agent() -> String {
    gloo_utils::window().navigator().user_agent().unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn user_agent() -> String {
    String::new()
}

pub(crate) fn auth_header(token: Option<&str>) -> String {
    let token = token.map(|t| format!(r#", Token="{t}""#)).unwrap_or_default();
    DEVICE_NAME.with(|device| {
        format!(
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="{device}", DeviceId="jf-web-wasm", Version="12.4.0"{token}"#
        )
    })
}

/// Gives the session this browser's name, which it doesn't have if it is from before the client
/// named itself so.
pub async fn name_session(auth: &SessionAuth) -> Result<(), String> {
    post_empty("/Sessions/Capabilities/Full", Some(&auth.token), None).await
}

/// True when an error string from the helpers below is an HTTP 404.
pub fn is_not_found(err: &str) -> bool {
    err == "HTTP 404" || err.starts_with("HTTP 404:")
}

pub async fn get_json<T: DeserializeOwned>(url: &str, token: Option<&str>) -> Result<T, String> {
    let mut req = Request::get(url).header("X-Emby-Authorization", &auth_header(token));
    if let Some(t) = token {
        req = req.header("X-Emby-Token", t);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.ok() {
        handle_http_status(resp.status(), token.is_some());
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<T>().await.map_err(|e| e.to_string())
}

pub async fn post_json<T: DeserializeOwned>(
    url: &str,
    token: Option<&str>,
    body: &Value,
) -> Result<T, String> {
    let mut req = Request::post(url).header("X-Emby-Authorization", &auth_header(token));
    if let Some(t) = token {
        req = req.header("X-Emby-Token", t);
    }
    let resp = req
        .json(body)
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.ok() {
        handle_http_status(resp.status(), token.is_some());
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<T>().await.map_err(|e| e.to_string())
}

pub async fn post_empty(url: &str, token: Option<&str>, body: Option<&Value>) -> Result<(), String> {
    post_empty_with_headers(url, token, body, &[]).await
}

pub async fn post_empty_with_headers(
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
    extra_headers: &[(&str, &str)],
) -> Result<(), String> {
    let mut req = Request::post(url).header("X-Emby-Authorization", &auth_header(token));
    for (name, value) in extra_headers {
        req = req.header(name, value);
    }
    if let Some(t) = token {
        req = req.header("X-Emby-Token", t);
    }
    let resp = if let Some(b) = body {
        req.json(b)
            .map_err(|e| e.to_string())?
            .send()
            .await
            .map_err(|e| e.to_string())?
    } else {
        req.send().await.map_err(|e| e.to_string())?
    };
    if !resp.ok() {
        handle_http_status(resp.status(), token.is_some());
        let status = resp.status();
        let msg = resp.text().await.unwrap_or_default();
        let msg = msg.trim();
        return Err(if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {msg}")
        });
    }
    Ok(())
}

pub async fn delete_empty(url: &str, token: Option<&str>) -> Result<(), String> {
    let mut req = Request::delete(url).header("X-Emby-Authorization", &auth_header(token));
    if let Some(t) = token {
        req = req.header("X-Emby-Token", t);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.ok() {
        handle_http_status(resp.status(), token.is_some());
        let body = resp.text().await.unwrap_or_default();
        return Err(http_error(resp.status(), &body));
    }
    Ok(())
}

/// `HTTP <status>`, followed by the server's `{"error": "..."}` message when it sent one.
fn http_error(status: u16, body: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|e| e.as_str())
    {
        Some(msg) => format!("HTTP {status}: {msg}"),
        None => format!("HTTP {status}"),
    }
}

pub async fn fetch_public_info() -> Result<PublicSystemInfo, String> {
    get_json("/System/Info/Public", None).await
}

pub async fn validate_session(auth: &SessionAuth) -> Result<UserDto, String> {
    get_json("/Users/Me", Some(&auth.token)).await
}

pub async fn authenticate(username: &str, password: &str) -> Result<SessionAuth, String> {
    let res: AuthResult = post_json(
        "/Users/AuthenticateByName",
        None,
        &json!({ "Username": username, "Pw": password }),
    )
    .await?;
    Ok(SessionAuth {
        token: res.access_token,
        user: res.user,
        image_token: None,
        image_token_fetched_at: None,
    })
}

/// An item token is reused until it has this little time left; then a fresh one is minted.
const STREAM_TOKEN_RENEW_BEFORE_MS: f64 = 30.0 * 60.0 * 1000.0;

/// The image token (valid for 24 hours) is replaced once it is this old.
const IMAGE_TOKEN_MAX_AGE_MS: f64 = 12.0 * 60.0 * 60.0 * 1000.0;

#[derive(Debug, Clone, PartialEq)]
struct CachedStreamToken {
    token: String,
    expires_at_ms: f64,
}

thread_local! {
    /// Item tokens by (user id, item id), kept in memory only.
    static ITEM_STREAM_TOKENS: RefCell<HashMap<(String, String), CachedStreamToken>> =
        RefCell::new(HashMap::new());
}

/// How long the URL an item token goes into needs the token to stay valid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TokenNeed {
    /// Progressive fMP4 transcodes (one long response, authorized once when it starts),
    /// subtitles and downloads: 30 minutes of life is enough.
    Short,
    /// Direct play, native HLS and Cast loads: the player keeps using the URL (Range requests,
    /// playlist and segment fetches, whose tokens the server caps at the presented token's
    /// expiry) until the end, so the token must outlive the `remaining_secs` of media left from
    /// the start position, plus 30 minutes. Infinite or NaN when the runtime is unknown.
    Covering { remaining_secs: f64 },
}

/// The cached token, if it lives long enough for `need` at `now_ms`; `None` means mint anew.
fn reusable_stream_token(
    cached: Option<&CachedStreamToken>,
    now_ms: f64,
    need: TokenNeed,
) -> Option<String> {
    let needed_ms = match need {
        TokenNeed::Short => STREAM_TOKEN_RENEW_BEFORE_MS,
        TokenNeed::Covering { remaining_secs } if remaining_secs.is_nan() => f64::INFINITY,
        TokenNeed::Covering { remaining_secs } => {
            remaining_secs.max(0.0) * 1000.0 + STREAM_TOKEN_RENEW_BEFORE_MS
        }
    };
    cached
        .filter(|c| c.expires_at_ms - now_ms > needed_ms)
        .map(|c| c.token.clone())
}

/// The token for media URLs of `item_id` (an item or a Live TV channel): the cached one while
/// it lives long enough for `need`, otherwise a new one from `POST /Items/{id}/StreamToken`.
pub async fn item_stream_token(
    auth: &SessionAuth,
    item_id: &str,
    need: TokenNeed,
) -> Result<String, String> {
    let key = (auth.user.id.clone(), item_id.to_string());
    let now_ms = js_sys::Date::now();
    let cached =
        ITEM_STREAM_TOKENS.with(|c| reusable_stream_token(c.borrow().get(&key), now_ms, need));
    if let Some(token) = cached {
        return Ok(token);
    }
    let url = format!("/Items/{item_id}/StreamToken");
    let minted: StreamTokenDto = post_json(&url, Some(&auth.token), &json!({})).await?;
    let entry = CachedStreamToken {
        token: minted.stream_token.clone(),
        // Counted from before the request, so the token never outlives its cache entry.
        expires_at_ms: now_ms + minted.expires_in_seconds as f64 * 1000.0,
    };
    ITEM_STREAM_TOKENS.with(|c| c.borrow_mut().insert(key, entry));
    Ok(minted.stream_token)
}

/// True when the session has no image token, or one fetched over 12 hours ago (or, after a
/// clock change, in the future).
pub fn image_token_needs_refresh(auth: &SessionAuth, now_ms: f64) -> bool {
    match (&auth.image_token, auth.image_token_fetched_at) {
        (Some(_), Some(at)) => !(0.0..IMAGE_TOKEN_MAX_AGE_MS).contains(&(now_ms - at)),
        _ => true,
    }
}

/// Fetches a new image token for `auth` and stores it in the saved session. Returns the updated
/// session, or `None` when the saved session is no longer `auth`'s (signed out meanwhile).
/// The user's transcodes, their limits and the last stream a limit refused them.
pub async fn fetch_transcode_limits(auth: &SessionAuth) -> Result<TranscodeLimitsDto, String> {
    get_json("/Videos/TranscodeLimits", Some(&auth.token)).await
}

pub async fn refresh_image_token(auth: &SessionAuth) -> Result<Option<SessionAuth>, String> {
    let fetched_at = js_sys::Date::now();
    let res: StreamTokenDto = post_json("/Auth/ImageToken", Some(&auth.token), &json!({})).await?;
    let Some(mut current) = load_session().filter(|s| s.token == auth.token) else {
        return Ok(None);
    };
    current.image_token = Some(res.stream_token);
    current.image_token_fetched_at = Some(fetched_at);
    save_session(&current);
    Ok(Some(current))
}

pub async fn complete_startup(
    username: &str,
    password: &str,
    setup_token: Option<&str>,
) -> Result<(), String> {
    let headers: Vec<(&str, &str)> = setup_token
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| vec![("X-Jellyfin-Setup-Token", t)])
        .unwrap_or_default();
    post_empty_with_headers(
        "/Startup/User",
        None,
        Some(&json!({ "Name": username, "Password": password })),
        &headers,
    )
    .await?;
    post_empty_with_headers("/Startup/Complete", None, None, &headers).await?;
    Ok(())
}

pub async fn fetch_views(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> =
        get_json(&format!("/Users/{}/Views", auth.user.id), Some(&auth.token)).await?;
    Ok(q.items)
}

pub async fn fetch_resume(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> = get_json(
        &format!("/Users/{}/Items/Resume?Limit=12", auth.user.id),
        Some(&auth.token),
    )
    .await?;
    Ok(q.items)
}

pub async fn fetch_next_up(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> = get_json(
        &format!("/Shows/NextUp?UserId={}&Limit=12", auth.user.id),
        Some(&auth.token),
    )
    .await?;
    Ok(q.items)
}

pub async fn fetch_latest_movies(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> = get_json(
        "/Items?Recursive=true&IncludeItemTypes=Movie&SortBy=DateCreated&SortOrder=Descending&Limit=16",
        Some(&auth.token),
    )
    .await?;
    Ok(q.items)
}

pub async fn fetch_latest_shows(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> = get_json(
        "/Items?Recursive=true&IncludeItemTypes=Series&SortBy=DateCreated&SortOrder=Descending&Limit=16",
        Some(&auth.token),
    )
    .await?;
    Ok(q.items)
}

pub async fn fetch_items(auth: &SessionAuth, query: &str) -> Result<QueryResult<BaseItemDto>, String> {
    get_json(&format!("/Items?{query}"), Some(&auth.token)).await
}

pub async fn fetch_item(auth: &SessionAuth, id: &str) -> Result<BaseItemDto, String> {
    get_json(&format!("/Users/{}/Items/{id}", auth.user.id), Some(&auth.token)).await
}

/// The server's copy of a remote image it offered (search results, the image picker); takes
/// the image token.
pub fn remote_image_src(image_token: Option<&str>, url: &str) -> String {
    let params = [format!("imageUrl={}", crate::router::encode_param(url))];
    media_url("/Items/RemoteSearch/Image".to_string(), image_token, &params)
}

/// Every provider's matches for an item (`kind`: Series, Movie, Person).
pub async fn remote_search(auth: &SessionAuth, kind: &str, body: &Value) -> Result<Vec<RemoteSearchResult>, String> {
    post_json(&format!("/Items/RemoteSearch/{kind}"), Some(&auth.token), body).await
}

/// Gives the item the match's ids and refreshes it from them.
pub async fn apply_remote_result(
    auth: &SessionAuth,
    item_id: &str,
    result: &RemoteSearchResult,
    replace_images: bool,
) -> Result<(), String> {
    let body = serde_json::to_value(result).map_err(|e| e.to_string())?;
    post_empty(
        &format!("/Items/RemoteSearch/Apply/{item_id}?ReplaceAllImages={replace_images}"),
        Some(&auth.token),
        Some(&body),
    )
    .await
}

pub async fn fetch_remote_image_providers(auth: &SessionAuth, item_id: &str) -> Result<Vec<ImageProviderInfo>, String> {
    get_json(&format!("/Items/{item_id}/RemoteImages/Providers"), Some(&auth.token)).await
}

pub async fn fetch_remote_images(
    auth: &SessionAuth,
    item_id: &str,
    image_type: &str,
    provider: &str,
    all_languages: bool,
) -> Result<RemoteImagesResult, String> {
    let mut url = format!(
        "/Items/{item_id}/RemoteImages?Type={}&IncludeAllLanguages={all_languages}",
        crate::router::encode_param(image_type)
    );
    if !provider.is_empty() {
        url.push_str(&format!("&ProviderName={}", crate::router::encode_param(provider)));
    }
    get_json(&url, Some(&auth.token)).await
}

pub async fn download_remote_image(auth: &SessionAuth, item_id: &str, image_type: &str, url: &str) -> Result<(), String> {
    post_empty(
        &format!(
            "/Items/{item_id}/RemoteImages/Download?Type={}&ImageUrl={}",
            crate::router::encode_param(image_type),
            crate::router::encode_param(url)
        ),
        Some(&auth.token),
        None,
    )
    .await
}

/// A person, by name.
pub async fn fetch_person(auth: &SessionAuth, name: &str) -> Result<BaseItemDto, String> {
    get_json(&format!("/Persons/{}", crate::router::encode_param(name)), Some(&auth.token)).await
}

/// The library items a person appears in, newest first.
pub async fn fetch_person_items(auth: &SessionAuth, person_id: &str) -> Result<Vec<BaseItemDto>, String> {
    let url = format!(
        "/Items?Recursive=true&PersonIds={}&SortBy=PremiereDate&SortOrder=Descending&Limit=200",
        crate::router::encode_param(person_id)
    );
    let q: QueryResult<BaseItemDto> = get_json(&url, Some(&auth.token)).await?;
    Ok(q.items)
}

pub async fn fetch_similar(auth: &SessionAuth, id: &str) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> =
        get_json(&format!("/Items/{id}/Similar?Limit=12"), Some(&auth.token)).await?;
    Ok(q.items)
}

pub async fn fetch_seasons(auth: &SessionAuth, series_id: &str) -> Result<Vec<BaseItemDto>, String> {
    let q: QueryResult<BaseItemDto> =
        get_json(&format!("/Shows/{series_id}/Seasons"), Some(&auth.token)).await?;
    Ok(q.items)
}

pub async fn fetch_episodes(
    auth: &SessionAuth,
    series_id: &str,
    season_id: Option<&str>,
) -> Result<Vec<BaseItemDto>, String> {
    let url = match season_id {
        Some(sid) => format!("/Shows/{series_id}/Episodes?seasonId={sid}"),
        None => format!("/Shows/{series_id}/Episodes"),
    };
    let q: QueryResult<BaseItemDto> = get_json(&url, Some(&auth.token)).await?;
    Ok(q.items)
}

/// The server's name for the header of `GET /Sessions` that names the caller's own session.
const OWN_SESSION_HEADER: &str = "X-Own-Session-Id";

/// The sessions of one device, or all the user may see, and the id of this browser's own.
pub async fn fetch_sessions(
    auth: &SessionAuth,
    device_id: Option<&str>,
) -> Result<(Vec<crate::playback_transfer::SessionInfo>, String), String> {
    let url = match device_id {
        Some(id) => format!("/Sessions?deviceId={}", crate::router::encode_param(id)),
        None => "/Sessions".to_string(),
    };
    let resp = Request::get(&url)
        .header("X-Emby-Authorization", &auth_header(Some(&auth.token)))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.ok() {
        handle_http_status(resp.status(), true);
        return Err(format!("HTTP {}", resp.status()));
    }
    let own = resp.headers().get(OWN_SESSION_HEADER).ok_or("no session id")?;
    Ok((resp.json().await.map_err(|e| e.to_string())?, own))
}

pub async fn fetch_playback_info(
    auth: &SessionAuth,
    item_id: &str,
) -> Result<PlaybackInfoResponse, String> {
    post_json(
        &format!("/Items/{item_id}/PlaybackInfo"),
        Some(&auth.token),
        &json!({}),
    )
    .await
}

pub async fn fetch_media_segments(
    auth: &SessionAuth,
    item_id: &str,
) -> Result<Vec<MediaSegmentDto>, String> {
    let q: QueryResult<MediaSegmentDto> =
        get_json(&format!("/MediaSegments/{item_id}"), Some(&auth.token)).await?;
    Ok(q.items)
}

pub async fn toggle_favorite(auth: &SessionAuth, item_id: &str, current: bool) -> Result<(), String> {
    let url = format!("/Users/{}/FavoriteItems/{item_id}", auth.user.id);
    if current {
        delete_empty(&url, Some(&auth.token)).await
    } else {
        post_empty(&url, Some(&auth.token), None).await
    }
}

pub async fn toggle_played(auth: &SessionAuth, item_id: &str, current: bool) -> Result<(), String> {
    let url = format!("/Users/{}/PlayedItems/{item_id}", auth.user.id);
    if current {
        delete_empty(&url, Some(&auth.token)).await
    } else {
        post_empty(&url, Some(&auth.token), None).await
    }
}

/// `path`, then its query: the media token first (as `stream_token=`), then `params`.
fn media_url(path: String, token: Option<&str>, params: &[String]) -> String {
    let query: Vec<String> = token
        .map(|t| format!("stream_token={t}"))
        .into_iter()
        .chain(params.iter().cloned())
        .collect();
    if query.is_empty() {
        path
    } else {
        format!("{path}?{}", query.join("&"))
    }
}

/// Image URLs take the image token (or an item token for that item). Without one yet, the URL
/// has no token: it fails until the token arrives and the image re-renders.
pub fn image_url_sized(
    item_id: &str,
    kind: &str,
    image_token: Option<&str>,
    tag: Option<&str>,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> String {
    let mut params = Vec::new();
    if let Some(t) = tag.filter(|t| !t.is_empty()) {
        params.push(format!("tag={t}"));
    }
    if let Some(w) = max_width {
        params.push(format!("maxWidth={w}"));
    }
    if let Some(h) = max_height {
        params.push(format!("maxHeight={h}"));
    }
    if max_width.is_some() || max_height.is_some() {
        params.push("quality=90".to_string());
    }
    media_url(format!("/Items/{item_id}/Images/{kind}"), image_token, &params)
}

pub fn item_image_url_sized(
    item: &BaseItemDto,
    kind: &str,
    image_token: Option<&str>,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> String {
    let tag = if kind.eq_ignore_ascii_case("Backdrop") {
        item.backdrop_image_tags
            .first()
            .map(|s| s.as_str())
            .or_else(|| item.image_tags.get(kind).map(|s| s.as_str()))
    } else {
        item.image_tags.get(kind).map(|s| s.as_str())
    };
    image_url_sized(&item.id, kind, image_token, tag, max_width, max_height)
}

/// Portrait of the `index`-th cast or crew member of `owner_id`.
pub fn person_image_url(owner_id: &str, index: usize, image_token: Option<&str>) -> String {
    let params = ["maxWidth=240".to_string(), "quality=90".to_string()];
    media_url(format!("/Items/{owner_id}/Cast/{index}/Image"), image_token, &params)
}

/// A plugin's logo; takes the image token.
pub fn plugin_image_url(plugin_id: &str, image_token: Option<&str>) -> String {
    media_url(format!("/Plugins/{plugin_id}/Image"), image_token, &[])
}

/// The original file, for the Download link; takes an item token.
pub fn download_url(item_id: &str, stream_token: &str) -> String {
    format!("/Videos/{item_id}/stream?static=true&stream_token={stream_token}")
}

/// `token` is the image token, or an item token for `item` (as Cast posters use).
pub fn item_image_url(item: &BaseItemDto, kind: &str, token: Option<&str>) -> String {
    item_image_url_sized(item, kind, token, None, None)
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_device_is_named_after_the_browser_and_system() {
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko)";
        for (user_agent, name) in [
            (format!("{mac} Chrome/140.0.0.0 Safari/537.36"), "Chrome on macOS"),
            (format!("{mac} Version/18.5 Safari/605.1.15"), "Safari on macOS"),
            (format!("{mac} Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0"), "Edge on macOS"),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0".into(), "Firefox on Windows"),
            ("Mozilla/5.0 (Linux; Android 16; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36".into(), "Chrome on Android"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 Version/18.5 Mobile/15E148 Safari/604.1".into(), "Safari on iPhone"),
            ("curl/8".into(), "Browser"),
        ] {
            assert_eq!(device_name(&user_agent), name);
        }
        assert_eq!(
            auth_header(Some("t")),
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="Browser", DeviceId="jf-web-wasm", Version="12.4.0", Token="t""#
        );
    }

    #[test]
    fn http_error_includes_server_message() {
        assert_eq!(
            http_error(500, r#"{"error":"Could not delete x: read-only"}"#),
            "HTTP 500: Could not delete x: read-only"
        );
        assert_eq!(http_error(404, ""), "HTTP 404");
        assert_eq!(http_error(502, "<html>bad gateway</html>"), "HTTP 502");
    }

    use super::*;

    #[test]
    fn is_not_found_matches_only_404() {
        assert!(is_not_found("HTTP 404"));
        assert!(is_not_found("HTTP 404: not found"));
        assert!(!is_not_found("HTTP 401"));
        assert!(!is_not_found("HTTP 4040"));
        assert!(!is_not_found("network error"));
    }

    fn mk_sub(index: i32, lang: &str, is_default: bool, is_forced: bool) -> MediaStreamDto {
        MediaStreamDto {
            index,
            stream_type: "Subtitle".into(),
            language: Some(lang.into()),
            is_default,
            is_forced,
            ..Default::default()
        }
    }

    #[test]
    fn default_subtitle_language_and_mode_matching() {
        let streams = vec![
            MediaStreamDto {
                index: 0,
                stream_type: "Video".into(),
                ..Default::default()
            },
            mk_sub(2, "eng", true, false),
            mk_sub(17, "hu", false, true),
            mk_sub(18, "hun", false, false),
        ];

        // Default mode with Hungarian prefers non-forced Hungarian over forced
        let hun_pref = SubtitlePrefs {
            language: "hun".into(),
            mode: "Default".into(),
        };
        assert_eq!(select_default_subtitle(&streams, &hun_pref), Some(18));

        // ISO 639-1 alias ("hu") matches "hun"
        let hu_alias = SubtitlePrefs {
            language: "hu".into(),
            mode: "Default".into(),
        };
        assert_eq!(select_default_subtitle(&streams, &hu_alias), Some(18));

        // OnlyForced mode picks forced Hungarian (#17)
        let only_forced = SubtitlePrefs {
            language: "hun".into(),
            mode: "OnlyForced".into(),
        };
        assert_eq!(select_default_subtitle(&streams, &only_forced), Some(17));

        // None mode disables subtitles even when language is set
        let none_mode = SubtitlePrefs {
            language: "hun".into(),
            mode: "None".into(),
        };
        assert_eq!(select_default_subtitle(&streams, &none_mode), None);

        // Always mode falls back to default subtitle when preferred language is absent
        let always_fallback = SubtitlePrefs {
            language: "jpn".into(),
            mode: "Always".into(),
        };
        assert_eq!(select_default_subtitle(&streams, &always_fallback), Some(2));
    }

    #[test]
    fn image_url_includes_etag_when_present() {
        let mut item = BaseItemDto {
            id: "item123".into(),
            ..Default::default()
        };
        assert_eq!(
            item_image_url(&item, "Primary", Some("tok")),
            "/Items/item123/Images/Primary?stream_token=tok"
        );

        item.image_tags
            .insert("Primary".into(), "abcdef123456".into());
        item.backdrop_image_tags.push("bd987654".into());

        assert_eq!(
            item_image_url(&item, "Primary", Some("tok")),
            "/Items/item123/Images/Primary?stream_token=tok&tag=abcdef123456"
        );
        assert_eq!(
            item_image_url(&item, "Backdrop", Some("tok")),
            "/Items/item123/Images/Backdrop?stream_token=tok&tag=bd987654"
        );
        assert_eq!(
            item_image_url_sized(&item, "Primary", Some("tok"), Some(300), None),
            "/Items/item123/Images/Primary?stream_token=tok&tag=abcdef123456&maxWidth=300\
             &quality=90"
        );
    }

    #[test]
    fn image_url_without_image_token_has_no_token() {
        let item = BaseItemDto {
            id: "item123".into(),
            ..Default::default()
        };
        assert_eq!(item_image_url(&item, "Primary", None), "/Items/item123/Images/Primary");
        assert_eq!(
            image_url_sized("item123", "Primary", None, Some("t1"), None, Some(200)),
            "/Items/item123/Images/Primary?tag=t1&maxHeight=200&quality=90"
        );
        assert_eq!(
            person_image_url("item123", 2, None),
            "/Items/item123/Cast/2/Image?maxWidth=240&quality=90"
        );
    }

    #[test]
    fn item_token_reused_until_30_minutes_before_expiry() {
        const MIN: f64 = 60_000.0;
        let cached = CachedStreamToken {
            token: "st1.cached".into(),
            expires_at_ms: 360.0 * MIN,
        };
        let short = TokenNeed::Short;
        assert_eq!(reusable_stream_token(Some(&cached), 0.0, short).as_deref(), Some("st1.cached"));
        assert_eq!(
            reusable_stream_token(Some(&cached), 329.0 * MIN, short).as_deref(),
            Some("st1.cached")
        );
        assert_eq!(reusable_stream_token(Some(&cached), 330.0 * MIN, short), None);
        assert_eq!(reusable_stream_token(Some(&cached), 400.0 * MIN, short), None);
        assert_eq!(reusable_stream_token(None, 0.0, short), None);
    }

    #[test]
    fn covering_token_must_outlive_the_remaining_runtime() {
        const MIN: f64 = 60_000.0;
        // Minted at 0 with the server's 6 h lifetime.
        let cached = CachedStreamToken {
            token: "st1.cached".into(),
            expires_at_ms: 360.0 * MIN,
        };
        let direct = |remaining_min: f64| TokenNeed::Covering {
            remaining_secs: remaining_min * 60.0,
        };
        // 2 h left to play: reused while more than 2 h 30 min of life remains.
        assert_eq!(
            reusable_stream_token(Some(&cached), 0.0, direct(120.0)).as_deref(),
            Some("st1.cached")
        );
        assert_eq!(
            reusable_stream_token(Some(&cached), 209.0 * MIN, direct(120.0)).as_deref(),
            Some("st1.cached")
        );
        // Not enough life left for the rest of the item, though more than 30 minutes.
        assert_eq!(reusable_stream_token(Some(&cached), 210.0 * MIN, direct(120.0)), None);
        assert_eq!(reusable_stream_token(Some(&cached), 300.0 * MIN, direct(120.0)), None);
        // The same token still serves a transcode at that point.
        assert_eq!(
            reusable_stream_token(Some(&cached), 300.0 * MIN, TokenNeed::Short).as_deref(),
            Some("st1.cached")
        );
        // Runtime longer than the token lifetime: never reused, always minted fresh.
        assert_eq!(reusable_stream_token(Some(&cached), 0.0, direct(400.0)), None);
        assert_eq!(reusable_stream_token(Some(&cached), 0.0, direct(345.0)), None);
        // Unknown runtime: mint fresh.
        let unknown = TokenNeed::Covering { remaining_secs: f64::INFINITY };
        assert_eq!(reusable_stream_token(Some(&cached), 0.0, unknown), None);
        let nan = TokenNeed::Covering { remaining_secs: f64::NAN };
        assert_eq!(reusable_stream_token(Some(&cached), 0.0, nan), None);
        assert_eq!(reusable_stream_token(None, 0.0, direct(10.0)), None);
    }

    #[test]
    fn image_token_refreshed_when_missing_or_older_than_12_hours() {
        const HOUR: f64 = 3_600_000.0;
        let mut auth = SessionAuth {
            token: "session".into(),
            user: UserDto::default(),
            image_token: None,
            image_token_fetched_at: None,
        };
        assert!(image_token_needs_refresh(&auth, 100.0 * HOUR));

        auth.image_token = Some("st1.images".into());
        assert!(image_token_needs_refresh(&auth, 100.0 * HOUR));

        auth.image_token_fetched_at = Some(100.0 * HOUR);
        assert!(!image_token_needs_refresh(&auth, 100.0 * HOUR));
        assert!(!image_token_needs_refresh(&auth, 111.9 * HOUR));
        assert!(image_token_needs_refresh(&auth, 112.0 * HOUR));
        // Clock set back: fetch a new one rather than trust the age.
        assert!(image_token_needs_refresh(&auth, 99.0 * HOUR));

        auth.image_token = None;
        assert!(image_token_needs_refresh(&auth, 100.0 * HOUR));
    }
}
