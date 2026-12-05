use gloo_net::http::Request;
use gloo_storage::{LocalStorage, Storage};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::models::*;

const AUTH_STORAGE_KEY: &str = "jf_rust_session_v1";

pub fn load_session() -> Option<SessionAuth> {
    LocalStorage::get(AUTH_STORAGE_KEY).ok()
}

pub fn save_session(s: &SessionAuth) {
    let _ = LocalStorage::set(AUTH_STORAGE_KEY, s);
}

pub fn clear_session() {
    LocalStorage::delete(AUTH_STORAGE_KEY);
}

fn auth_header(token: Option<&str>) -> String {
    match token {
        Some(t) => format!(
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="Browser", DeviceId="jf-web-wasm", Version="10.10.0", Token="{t}""#
        ),
        None => {
            r#"MediaBrowser Client="Jellyfin Rust Web", Device="Browser", DeviceId="jf-web-wasm", Version="10.10.0""#
                .to_string()
        }
    }
}

pub async fn get_json<T: DeserializeOwned>(url: &str, token: Option<&str>) -> Result<T, String> {
    let mut req = Request::get(url).header("X-Emby-Authorization", &auth_header(token));
    if let Some(t) = token {
        req = req.header("X-Emby-Token", t);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.ok() {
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
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<T>().await.map_err(|e| e.to_string())
}

pub async fn post_empty(url: &str, token: Option<&str>, body: Option<&Value>) -> Result<(), String> {
    let mut req = Request::post(url).header("X-Emby-Authorization", &auth_header(token));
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
        return Err(format!("HTTP {}", resp.status()));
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
        return Err(format!("HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn fetch_public_info() -> Result<PublicSystemInfo, String> {
    get_json("/System/Info/Public", None).await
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

pub async fn complete_startup(username: &str, password: &str) -> Result<(), String> {
    post_empty(
        "/Startup/User",
        None,
        Some(&json!({ "Name": username, "Password": password })),
    )
    .await?;
    post_empty("/Startup/Complete", None, None).await?;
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

pub async fn fetch_latest(auth: &SessionAuth) -> Result<Vec<BaseItemDto>, String> {
    get_json(
        &format!("/Users/{}/Items/Latest?Limit=16", auth.user.id),
        Some(&auth.token),
    )
    .await
}

pub async fn fetch_items(auth: &SessionAuth, query: &str) -> Result<QueryResult<BaseItemDto>, String> {
    get_json(&format!("/Items?{query}"), Some(&auth.token)).await
}

pub async fn fetch_item(auth: &SessionAuth, id: &str) -> Result<BaseItemDto, String> {
    get_json(&format!("/Users/{}/Items/{id}", auth.user.id), Some(&auth.token)).await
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
