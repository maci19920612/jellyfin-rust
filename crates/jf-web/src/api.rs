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
}

fn handle_http_status(status: u16, had_token: bool) {
    if status == 401 && had_token {
        clear_session();
        #[cfg(target_arch = "wasm32")]
        if let Ok(ev) = web_sys::Event::new(AUTH_EXPIRED_EVENT) {
            let _ = gloo_utils::window().dispatch_event(&ev);
        }
    }
}

fn auth_header(token: Option<&str>) -> String {
    match token {
        Some(t) => format!(
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="Browser", DeviceId="jf-web-wasm", Version="12.4.0", Token="{t}""#
        ),
        None => {
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="Browser", DeviceId="jf-web-wasm", Version="12.4.0""#
                .to_string()
        }
    }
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
    })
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

/// The server's copy of a remote image it offered (search results, the image picker).
pub fn remote_image_src(token: &str, url: &str) -> String {
    format!("/Items/RemoteSearch/Image?imageUrl={}&api_key={token}", crate::router::encode_param(url))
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

pub fn image_url(item_id: &str, kind: &str, token: &str) -> String {
    format!("/Items/{item_id}/Images/{kind}?api_key={token}")
}

pub fn image_url_tagged(item_id: &str, kind: &str, token: &str, tag: Option<&str>) -> String {
    match tag {
        Some(t) if !t.is_empty() => format!("/Items/{item_id}/Images/{kind}?api_key={token}&tag={t}"),
        _ => image_url(item_id, kind, token),
    }
}

pub fn image_url_sized(
    item_id: &str,
    kind: &str,
    token: &str,
    tag: Option<&str>,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> String {
    let mut url = image_url_tagged(item_id, kind, token, tag);
    if let Some(w) = max_width {
        url.push_str(&format!("&maxWidth={w}"));
    }
    if let Some(h) = max_height {
        url.push_str(&format!("&maxHeight={h}"));
    }
    if max_width.is_some() || max_height.is_some() {
        url.push_str("&quality=90");
    }
    url
}

pub fn item_image_url_sized(
    item: &BaseItemDto,
    kind: &str,
    token: &str,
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
    image_url_sized(&item.id, kind, token, tag, max_width, max_height)
}

#[allow(dead_code)]
pub fn item_image_url(item: &BaseItemDto, kind: &str, token: &str) -> String {
    item_image_url_sized(item, kind, token, None, None)
}

#[cfg(test)]
mod tests {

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
            item_image_url(&item, "Primary", "tok"),
            "/Items/item123/Images/Primary?api_key=tok"
        );

        item.image_tags
            .insert("Primary".into(), "abcdef123456".into());
        item.backdrop_image_tags.push("bd987654".into());

        assert_eq!(
            item_image_url(&item, "Primary", "tok"),
            "/Items/item123/Images/Primary?api_key=tok&tag=abcdef123456"
        );
        assert_eq!(
            item_image_url(&item, "Backdrop", "tok"),
            "/Items/item123/Images/Backdrop?api_key=tok&tag=bd987654"
        );
        assert_eq!(
            item_image_url_sized(&item, "Primary", "tok", Some(300), None),
            "/Items/item123/Images/Primary?api_key=tok&tag=abcdef123456&maxWidth=300&quality=90"
        );
    }
}
