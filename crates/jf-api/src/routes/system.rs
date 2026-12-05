use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use http::{header, StatusCode};
use jf_db::ActivityLogRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::dto::{BrandingOptions, PublicSystemInfo, QueryResult, SystemInfo};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/Health", get(health))
        .route("/System/Info", get(system_info))
        .route("/System/Info/Public", get(public_system_info))
        .route("/System/Ping", get(ping).post(ping))
        .route("/System/Restart", post(restart_server))
        .route("/System/Endpoint", get(system_endpoint))
        .route("/System/Configuration", get(get_configuration).post(update_configuration))
        .route("/System/ActivityLog/Entries", get(activity_log_entries))
        .route("/Branding/Configuration", get(branding_configuration))
        .route("/Branding/Css", get(branding_css))
        .route("/Branding/Css.css", get(branding_css))
        .route("/GetUtcTime", get(get_utc_time))
        .route("/Localization/Cultures", get(cultures))
        .route("/Localization/Countries", get(countries))
        .route("/Environment/Drives", get(drives))
        .route("/Environment/DirectoryContents", get(directory_contents))
}

async fn health() -> &'static str {
    "Healthy"
}

async fn ping() -> &'static str {
    "Jellyfin Server"
}

async fn restart_server(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.transcode.cleanup_all().await;
    Ok(StatusCode::NO_CONTENT)
}

async fn public_system_info(
    State(state): State<AppState>,
) -> Result<Json<PublicSystemInfo>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let server_name = state
        .db
        .get_config("server_name")
        .await?
        .unwrap_or_else(|| "Jellyfin Rust".to_string());
    let completed = state.db.is_startup_wizard_completed().await?;

    Ok(Json(PublicSystemInfo {
        local_address: "http://localhost:8096".to_string(),
        server_name,
        version: state.server_version.clone(),
        product_name: "Jellyfin Server".to_string(),
        operating_system: std::env::consts::OS.to_string(),
        id: server_id,
        startup_wizard_completed: completed,
    }))
}

async fn system_info(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<SystemInfo>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let server_name = state
        .db
        .get_config("server_name")
        .await?
        .unwrap_or_else(|| "Jellyfin Rust".to_string());
    let completed = state.db.is_startup_wizard_completed().await?;

    Ok(Json(SystemInfo {
        local_address: "http://localhost:8096".to_string(),
        server_name,
        version: state.server_version.clone(),
        product_name: "Jellyfin Server".to_string(),
        operating_system: std::env::consts::OS.to_string(),
        id: server_id,
        startup_wizard_completed: completed,
        supports_library_monitor: false,
        can_self_restart: false,
        can_launch_web_browser: false,
        has_pending_restart: false,
        is_shutting_down: false,
        has_update_available: false,
    }))
}

async fn system_endpoint(_auth: AuthUser) -> Json<Value> {
    Json(json!({ "IsLocal": true, "IsInNetwork": true }))
}

async fn get_configuration(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "ServerName": state.db.get_config("server_name").await?.unwrap_or_else(|| "Jellyfin Rust".into()),
        "UICulture": state.db.get_config("ui_culture").await?.unwrap_or_else(|| "en-US".into()),
        "MetadataCountryCode": state.db.get_config("metadata_country").await?.unwrap_or_else(|| "US".into()),
        "PreferredMetadataLanguage": state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into()),
        "IsStartupWizardCompleted": state.db.is_startup_wizard_completed().await?,
        "QuickConnectAvailable": true
    })))
}

async fn update_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    if let Some(name) = body.get("ServerName").and_then(|v| v.as_str()) {
        state.db.set_config("server_name", name).await?;
    }
    if let Some(culture) = body.get("UICulture").and_then(|v| v.as_str()) {
        state.db.set_config("ui_culture", culture).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivityQuery {
    #[serde(alias = "StartIndex")]
    start_index: Option<i64>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

async fn activity_log_entries(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ActivityQuery>,
) -> Result<Json<QueryResult<ActivityLogRow>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let start = q.start_index.unwrap_or(0);
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let (items, total) = state.db.list_activity_log(start, limit).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: start,
    }))
}

async fn branding_configuration(
    State(state): State<AppState>,
) -> Result<Json<BrandingOptions>, ApiError> {
    Ok(Json(BrandingOptions {
        login_disclaimer: state
            .db
            .get_config("branding_login_disclaimer")
            .await?
            .unwrap_or_default(),
        custom_css: state
            .db
            .get_config("branding_custom_css")
            .await?
            .unwrap_or_default(),
        splashscreen_enabled: false,
    }))
}

async fn branding_css(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let css = state
        .db
        .get_config("branding_custom_css")
        .await?
        .unwrap_or_default();
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        css,
    ))
}

async fn get_utc_time() -> Json<Value> {
    let now = Utc::now().to_rfc3339();
    Json(json!({
        "RequestReceptionTime": now,
        "ResponseTransmissionTime": now
    }))
}

async fn cultures() -> Json<Value> {
    Json(json!([
        { "Name": "English", "DisplayName": "English", "TwoLetterISOLanguageName": "en", "ThreeLetterISOLanguageName": "eng" },
        { "Name": "Hungarian", "DisplayName": "Magyar", "TwoLetterISOLanguageName": "hu", "ThreeLetterISOLanguageName": "hun" },
        { "Name": "German", "DisplayName": "Deutsch", "TwoLetterISOLanguageName": "de", "ThreeLetterISOLanguageName": "ger" },
        { "Name": "French", "DisplayName": "Français", "TwoLetterISOLanguageName": "fr", "ThreeLetterISOLanguageName": "fre" },
        { "Name": "Spanish", "DisplayName": "Español", "TwoLetterISOLanguageName": "es", "ThreeLetterISOLanguageName": "spa" }
    ]))
}

async fn countries() -> Json<Value> {
    Json(json!([
        { "Name": "United States", "DisplayName": "United States", "TwoLetterISORegionName": "US", "ThreeLetterISORegionName": "USA" },
        { "Name": "Hungary", "DisplayName": "Hungary", "TwoLetterISORegionName": "HU", "ThreeLetterISORegionName": "HUN" },
        { "Name": "Germany", "DisplayName": "Germany", "TwoLetterISORegionName": "DE", "ThreeLetterISORegionName": "DEU" },
        { "Name": "United Kingdom", "DisplayName": "United Kingdom", "TwoLetterISORegionName": "GB", "ThreeLetterISORegionName": "GBR" }
    ]))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct FsEntryDto {
    name: String,
    path: String,
    #[serde(rename = "Type")]
    entry_type: String,
}

async fn drives(_auth: AuthUser) -> Json<Vec<FsEntryDto>> {
    Json(vec![FsEntryDto {
        name: "/".to_string(),
        path: "/".to_string(),
        entry_type: "Directory".to_string(),
    }])
}

#[derive(Debug, Deserialize)]
struct DirQuery {
    path: String,
}

async fn directory_contents(
    auth: AuthUser,
    Query(q): Query<DirQuery>,
) -> Result<Json<Vec<FsEntryDto>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&q.path)
        .map_err(|_| ApiError::NotFound(format!("Directory {} not found", q.path)))?;
    for e in rd.filter_map(Result::ok) {
        let p = e.path();
        let entry_type = if p.is_dir() { "Directory" } else { "File" };
        entries.push(FsEntryDto {
            name: e.file_name().to_string_lossy().to_string(),
            path: p.to_string_lossy().to_string(),
            entry_type: entry_type.to_string(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(entries))
}
