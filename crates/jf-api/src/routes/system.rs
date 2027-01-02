use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use http::{header, StatusCode};
use jf_db::ActivityLogRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client_ip::ClientIp;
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
        .route("/System/Shutdown", post(shutdown_server))
        .route("/System/Info/Storage", get(system_storage_info))
        .route("/System/Endpoint", get(system_endpoint))
        .route("/System/Configuration", get(get_configuration).post(update_configuration))
        .route(
            "/System/Configuration/branding",
            get(branding_configuration).post(update_branding_configuration),
        )
        .route("/System/ActivityLog/Entries", get(activity_log_entries))
        .route("/Branding/Configuration", get(branding_configuration))
        .route("/Branding/Css", get(branding_css))
        .route("/Branding/Css.css", get(branding_css))
        .route("/GetUtcTime", get(get_utc_time))
        .route("/Localization/Cultures", get(cultures))
        .route("/Localization/Countries", get(countries))
        .route("/Environment/Drives", get(drives))
        .route("/Environment/DirectoryContents", get(directory_contents))
        .route("/Environment/ParentPath", get(parent_path))
}

#[utoipa::path(
    get,
    path = "/health",
    tag = "System",
    summary = "Health check",
    responses(
        (status = 200, description = "Success", body = String, content_type = "text/plain"),
    ),
)]
async fn health() -> &'static str {
    "Healthy"
}

#[utoipa::path(
    get,
    path = "/Health",
    tag = "System",
    summary = "Health check",
    description = "Same as `GET /health`.",
    responses(
        (status = 200, description = "Success", body = String, content_type = "text/plain"),
    ),
)]
#[allow(dead_code)]
fn health_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/System/Ping",
    tag = "System",
    summary = "Ping the server",
    responses(
        (status = 200, description = "Success", body = String, content_type = "text/plain"),
    ),
)]
async fn ping() -> &'static str {
    "Jellyfin Server"
}

#[utoipa::path(
    post,
    path = "/System/Ping",
    tag = "System",
    description = "Same as the GET form.",
    summary = "Ping the server",
    responses(
        (status = 200, description = "Success", body = String, content_type = "text/plain"),
    ),
)]
#[allow(dead_code)]
fn ping_post() {}

#[utoipa::path(
    post,
    path = "/System/Restart",
    tag = "System",
    summary = "Restart the server",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/System/Shutdown",
    tag = "System",
    summary = "Shut down the server",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn shutdown_server(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.transcode.cleanup_all().await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/System/Info/Storage",
    tag = "System",
    summary = "Get storage info",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn system_storage_info(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let data = state.data_dir.to_string_lossy().to_string();
    let cache_path = state
        .db
        .get_config("cache_path")
        .await?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.data_dir.join("cache").to_string_lossy().to_string());
    let metadata_path = state
        .db
        .get_config("metadata_path")
        .await?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.data_dir.join("metadata").to_string_lossy().to_string());
    Ok(Json(json!({
        "CacheFolder": { "Path": cache_path },
        "ImageCacheFolder": { "Path": state.data_dir.join("cache/images").to_string_lossy().to_string() },
        "ProgramDataFolder": { "Path": data },
        "LogFolder": { "Path": state.data_dir.join("log").to_string_lossy().to_string() },
        "InternalMetadataFolder": { "Path": metadata_path },
        "TranscodingTempFolder": { "Path": state.data_dir.join("transcodes").to_string_lossy().to_string() },
        "WebFolder": { "Path": state.data_dir.join("web").to_string_lossy().to_string() }
    })))
}

#[utoipa::path(
    get,
    path = "/System/Info/Public",
    tag = "System",
    summary = "Get public server info",
    responses(
        (status = 200, description = "Success", body = PublicSystemInfo),
    ),
)]
async fn public_system_info(
    State(state): State<AppState>,
    client: ClientIp,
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
        setup_token_required: !completed && !client.is_local,
    }))
}

#[utoipa::path(
    get,
    path = "/System/Info",
    tag = "System",
    summary = "Get server info",
    responses(
        (status = 200, description = "Success", body = SystemInfo),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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
        build_commit: state.build_commit.clone(),
        build_dirty: state.build_dirty,
    }))
}

#[utoipa::path(
    get,
    path = "/System/Endpoint",
    tag = "System",
    summary = "Get the caller's connection info",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn system_endpoint(_auth: AuthUser) -> Json<Value> {
    Json(json!({ "IsLocal": true, "IsInNetwork": true }))
}

#[utoipa::path(
    get,
    path = "/System/Configuration",
    tag = "System",
    summary = "Get the server settings",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn get_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let qc = state
        .db
        .get_config("quick_connect_enabled")
        .await?
        .as_deref()
        != Some("false");
    let admin_json_raw = state
        .db
        .get_config("admin_config_json")
        .await?
        .unwrap_or_else(|| "{}".into());
    let admin_json: Value = serde_json::from_str(&admin_json_raw).unwrap_or_else(|_| json!({}));
    Ok(Json(json!({
        "ServerName": state.db.get_config("server_name").await?.unwrap_or_else(|| "Jellyfin Rust".into()),
        "UICulture": state.db.get_config("ui_culture").await?.unwrap_or_else(|| "en-US".into()),
        "CachePath": state.db.get_config("cache_path").await?.unwrap_or_default(),
        "MetadataPath": state.db.get_config("metadata_path").await?.unwrap_or_default(),
        "MetadataCountryCode": state.db.get_config("metadata_country").await?.unwrap_or_else(|| "US".into()),
        "PreferredMetadataLanguage": state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into()),
        "LibraryScanFanoutConcurrency": state.db.get_config("scan_concurrency").await?.unwrap_or_default(),
        "ParallelImageEncodingLimit": state.db.get_config("image_encoding_limit").await?.unwrap_or_default(),
        "IsStartupWizardCompleted": state.db.is_startup_wizard_completed().await?,
        "QuickConnectAvailable": qc,
        "TrickplayOptions": crate::trickplay::settings::load(&state.db).await?,
        "AdminConfig": admin_json
    })))
}

#[utoipa::path(
    post,
    path = "/System/Configuration",
    tag = "System",
    summary = "Save the server settings",
    request_body = serde_json::Value,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn update_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    // Checked before anything is stored, so a refused body changes nothing.
    let trickplay = body
        .get("TrickplayOptions")
        .map(crate::trickplay::TrickplayOptions::from_json)
        .transpose()
        .map_err(ApiError::BadRequest)?;
    if let Some(name) = body.get("ServerName").and_then(|v| v.as_str()) {
        state.db.set_config("server_name", name).await?;
    }
    if let Some(culture) = body.get("UICulture").and_then(|v| v.as_str()) {
        state.db.set_config("ui_culture", culture).await?;
    }
    if let Some(p) = body.get("CachePath").and_then(|v| v.as_str()) {
        state.db.set_config("cache_path", p).await?;
    }
    if let Some(p) = body.get("MetadataPath").and_then(|v| v.as_str()) {
        state.db.set_config("metadata_path", p).await?;
    }
    if let Some(c) = body.get("MetadataCountryCode").and_then(|v| v.as_str()) {
        state.db.set_config("metadata_country", c).await?;
    }
    if let Some(l) = body.get("PreferredMetadataLanguage").and_then(|v| v.as_str()) {
        state.db.set_config("metadata_language", l).await?;
    }
    if let Some(qc) = body.get("QuickConnectAvailable").and_then(|v| v.as_bool()) {
        state
            .db
            .set_config("quick_connect_enabled", if qc { "true" } else { "false" })
            .await?;
    }
    if let Some(sc) = body
        .get("LibraryScanFanoutConcurrency")
        .and_then(|v| v.as_str())
    {
        state.db.set_config("scan_concurrency", sc).await?;
    }
    if let Some(ie) = body
        .get("ParallelImageEncodingLimit")
        .and_then(|v| v.as_str())
    {
        state.db.set_config("image_encoding_limit", ie).await?;
    }
    if let Some(admin_cfg) = body.get("AdminConfig") {
        // Trickplay values live in `TrickplayOptions` and the libraries' options now.
        let mut admin_cfg = admin_cfg.clone();
        crate::trickplay::settings::strip_admin_trickplay(&mut admin_cfg);
        let raw = serde_json::to_string(&admin_cfg).unwrap_or_else(|_| "{}".into());
        state.db.set_config("admin_config_json", &raw).await?;
    }
    if let Some(options) = trickplay {
        crate::trickplay::settings::save(&state.db, &options).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ActivityQuery {
    #[serde(alias = "StartIndex")]
    start_index: Option<i64>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/System/ActivityLog/Entries",
    tag = "System",
    summary = "List activity log entries",
    params(
        ActivityQuery,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<ActivityLogRow>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/System/Configuration/branding",
    tag = "System",
    summary = "Get the branding options",
    responses(
        (status = 200, description = "Success", body = BrandingOptions),
    ),
)]
async fn branding_configuration(
    State(state): State<AppState>,
) -> Result<Json<BrandingOptions>, ApiError> {
    let splash = state
        .db
        .get_config("branding_splashscreen_enabled")
        .await?
        .as_deref()
        == Some("true");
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
        splashscreen_enabled: splash,
    }))
}

#[utoipa::path(
    get,
    path = "/Branding/Configuration",
    tag = "Branding",
    summary = "Get the branding options",
    description = "Same as `GET /System/Configuration/branding`.",
    responses(
        (status = 200, description = "Success", body = BrandingOptions),
    ),
)]
#[allow(dead_code)]
fn branding_configuration_doc_alias_1() {}


#[utoipa::path(
    post,
    path = "/System/Configuration/branding",
    tag = "System",
    summary = "Save the branding options",
    request_body = serde_json::Value,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn update_branding_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    if let Some(d) = body.get("LoginDisclaimer").and_then(|v| v.as_str()) {
        state.db.set_config("branding_login_disclaimer", d).await?;
    }
    if let Some(css) = body.get("CustomCss").and_then(|v| v.as_str()) {
        state.db.set_config("branding_custom_css", css).await?;
    }
    if let Some(sp) = body.get("SplashscreenEnabled").and_then(|v| v.as_bool()) {
        state
            .db
            .set_config(
                "branding_splashscreen_enabled",
                if sp { "true" } else { "false" },
            )
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn sanitize_css(raw: &str) -> String {
    let mut no_comments = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(n) = chars.next() {
                if n == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
            no_comments.push(' ');
        } else {
            no_comments.push(c);
        }
    }
    no_comments
        .lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !lower.contains("@import")
                && !lower.contains("url(")
                && !lower.contains("expression(")
                && !lower.contains("behavior:")
                && !lower.contains('\\')
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[utoipa::path(
    get,
    path = "/Branding/Css",
    tag = "Branding",
    summary = "Get the custom CSS",
    responses(
        (status = 200, description = "Custom CSS", body = String, content_type = "text/css"),
    ),
)]
async fn branding_css(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let raw = state
        .db
        .get_config("branding_custom_css")
        .await?
        .unwrap_or_default();
    let css = sanitize_css(&raw);
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        css,
    ))
}

#[utoipa::path(
    get,
    path = "/Branding/Css.css",
    tag = "Branding",
    summary = "Get the custom CSS",
    description = "Same as `GET /Branding/Css`.",
    responses(
        (status = 200, description = "Custom CSS", body = String, content_type = "text/css"),
    ),
)]
#[allow(dead_code)]
fn branding_css_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/GetUtcTime",
    tag = "System",
    summary = "Get the server time",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
    ),
)]
async fn get_utc_time() -> Json<Value> {
    let now = Utc::now().to_rfc3339();
    Json(json!({
        "RequestReceptionTime": now,
        "ResponseTransmissionTime": now
    }))
}

#[utoipa::path(
    get,
    path = "/Localization/Cultures",
    tag = "Localization",
    summary = "List languages",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
    ),
)]
async fn cultures() -> Json<Value> {
    Json(json!([
        { "Name": "English", "DisplayName": "English", "TwoLetterISOLanguageName": "en", "ThreeLetterISOLanguageName": "eng" },
        { "Name": "Hungarian", "DisplayName": "Magyar", "TwoLetterISOLanguageName": "hu", "ThreeLetterISOLanguageName": "hun" },
        { "Name": "German", "DisplayName": "Deutsch", "TwoLetterISOLanguageName": "de", "ThreeLetterISOLanguageName": "ger" },
        { "Name": "French", "DisplayName": "Français", "TwoLetterISOLanguageName": "fr", "ThreeLetterISOLanguageName": "fre" },
        { "Name": "Spanish", "DisplayName": "Español", "TwoLetterISOLanguageName": "es", "ThreeLetterISOLanguageName": "spa" }
    ]))
}

#[utoipa::path(
    get,
    path = "/Localization/Countries",
    tag = "Localization",
    summary = "List countries",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
    ),
)]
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
#[derive(utoipa::ToSchema)]
struct FsEntryDto {
    name: String,
    path: String,
    #[serde(rename = "Type")]
    entry_type: String,
}

fn canonical_media_root(state: &AppState) -> std::path::PathBuf {
    std::fs::canonicalize(&state.media_dir).unwrap_or_else(|_| state.media_dir.clone())
}

#[utoipa::path(
    get,
    path = "/Environment/Drives",
    tag = "Environment",
    summary = "List the server's root folders",
    responses(
        (status = 200, description = "Success", body = Vec<FsEntryDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn drives(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<FsEntryDto>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let root = canonical_media_root(&state);
    let root_str = root.to_string_lossy().to_string();
    let mut entries = vec![FsEntryDto {
        name: root_str.clone(),
        path: root_str,
        entry_type: "Directory".to_string(),
    }];
    if let Ok(rd) = std::fs::read_dir(&root) {
        let mut subdirs: Vec<FsEntryDto> = rd
            .filter_map(Result::ok)
            .filter_map(|e| {
                let p = e.path();
                if p.is_dir() {
                    let fname = e.file_name().to_string_lossy().to_string();
                    if fname.starts_with('.') {
                        return None;
                    }
                    let full = p.to_string_lossy().to_string();
                    Some(FsEntryDto {
                        name: full.clone(),
                        path: full,
                        entry_type: "Directory".to_string(),
                    })
                } else {
                    None
                }
            })
            .collect();
        subdirs.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
        entries.extend(subdirs);
    }
    Ok(Json(entries))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DirQuery {
    #[serde(default)]
    path: String,
    #[serde(default, alias = "includeFiles")]
    include_files: bool,
}

#[utoipa::path(
    get,
    path = "/Environment/DirectoryContents",
    tag = "Environment",
    summary = "List a server folder",
    params(
        DirQuery,
    ),
    responses(
        (status = 200, description = "Success", body = Vec<FsEntryDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn directory_contents(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DirQuery>,
) -> Result<Json<Vec<FsEntryDto>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let root = canonical_media_root(&state);
    let canon_target = if q.path.trim().is_empty() {
        root.clone()
    } else {
        state.validate_path_in_media_dir(&q.path)?
    };
    if !canon_target.is_dir() {
        return Err(ApiError::NotFound("Directory not found".to_string()));
    }

    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&canon_target)
        .map_err(|_| ApiError::NotFound(format!("Directory {} not found", canon_target.display())))?;
    for e in rd.filter_map(Result::ok) {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = p.is_dir();
        if !is_dir && !q.include_files {
            continue;
        }
        entries.push(FsEntryDto {
            name,
            path: p.to_string_lossy().to_string(),
            entry_type: if is_dir { "Directory" } else { "File" }.to_string(),
        });
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(Json(entries))
}

#[utoipa::path(
    get,
    path = "/Environment/ParentPath",
    tag = "Environment",
    summary = "Get a folder's parent",
    params(
        DirQuery,
    ),
    responses(
        (status = 200, description = "Success", body = Option<String>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn parent_path(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DirQuery>,
) -> Result<Json<Option<String>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let root = canonical_media_root(&state);
    let requested = std::path::PathBuf::from(q.path.trim());
    let Ok(canon) = std::fs::canonicalize(&requested) else {
        return Ok(Json(None));
    };
    if canon == root || !canon.starts_with(&root) {
        return Ok(Json(None));
    }
    let parent = canon
        .parent()
        .filter(|p| p.starts_with(&root))
        .map(|p| p.to_string_lossy().to_string());
    Ok(Json(parent))
}
