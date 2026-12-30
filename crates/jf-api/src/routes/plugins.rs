//! `/Plugins`: listing, enabling, disabling, uninstalling and configuring plugins.

use std::path::{Path as FsPath, PathBuf};

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{header, StatusCode};
use jf_db::{normalize_id, PluginRow};
use jf_plugin_sdk::manifest::Manifest;
use jf_plugin_sdk::settings::{mask_secrets, merge_secrets, validate_settings};
use jf_plugins::{HostError, RuntimeStatus};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::error::ApiError;
use crate::extractors::{AuthUser, MediaAuth};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Plugins", get(list_plugins))
        .route("/Plugins/{plugin_id}", axum::routing::delete(uninstall_plugin))
        .route("/Plugins/{plugin_id}/{version}", axum::routing::delete(uninstall_plugin_version))
        .route("/Plugins/{plugin_id}/{version}/Enable", post(enable_plugin))
        .route("/Plugins/{plugin_id}/{version}/Disable", post(disable_plugin))
        .route(
            "/Plugins/{plugin_id}/Configuration",
            get(get_plugin_config).post(update_plugin_config),
        )
        .route("/Plugins/{plugin_id}/Image", get(plugin_image))
        .route("/Plugins/{plugin_id}/Manifest", get(plugin_manifest))
}

/// Jellyfin's `PluginInfo`, plus details for admins.
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct PluginInfoDto {
    name: String,
    version: String,
    id: String,
    description: String,
    status: &'static str,
    can_uninstall: bool,
    has_image: bool,
    configuration_file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ready: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stderr_tail: Option<Vec<String>>,
}

fn manifest_of(row: &PluginRow) -> Option<Manifest> {
    Manifest::parse(&row.manifest_json).ok()
}

/// The plugin's image, if it declares one that exists inside its folder.
fn image_path(row: &PluginRow, manifest: Option<&Manifest>) -> Option<PathBuf> {
    let name = manifest?.image.as_ref()?;
    let dir = std::fs::canonicalize(row.dir_path.as_ref()?).ok()?;
    let path = std::fs::canonicalize(dir.join(name)).ok()?;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (path.starts_with(&dir) && path.is_file() && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "svg" | "webp"))
        .then_some(path)
}

async fn plugin_info(state: &AppState, row: PluginRow, admin: bool) -> PluginInfoDto {
    let manifest = manifest_of(&row);
    let runtime = state.plugins.runtime_status(&row.id).await;
    let (status, ready, message) = match (row.status.as_str(), &runtime) {
        ("Disabled", _) => ("Disabled", false, None),
        ("NotFound", _) => ("Deleted", false, Some("The plugin's folder is gone".to_owned())),
        (_, RuntimeStatus::Malfunctioned { reason, .. }) => ("Malfunctioned", false, Some(reason.clone())),
        ("Malfunctioned", _) => ("Malfunctioned", false, row.last_error.clone()),
        (_, RuntimeStatus::Running { ready, message }) => ("Active", *ready, message.clone()),
        (_, RuntimeStatus::Backoff { .. }) => ("Active", false, Some("Restarting after a crash".into())),
        (_, RuntimeStatus::Starting) => ("Active", false, Some("Starting".into())),
        _ => ("Active", false, Some("Not running".into())),
    };
    let has_image = image_path(&row, manifest.as_ref()).is_some();
    let stderr_tail = if admin { Some(state.plugins.stderr_tail(&row.id).await) } else { None };
    PluginInfoDto {
        can_uninstall: row.source == "user",
        has_image,
        configuration_file_name: None,
        author: admin.then(|| manifest.as_ref().map(|m| m.author.clone()).unwrap_or_default()),
        source: admin.then(|| row.source.clone()),
        ready: admin.then_some(ready),
        status_message: if admin { message } else { None },
        stderr_tail,
        status,
        name: row.name,
        version: row.version,
        id: row.id,
        description: row.description,
    }
}

#[utoipa::path(
    get,
    path = "/Plugins",
    tag = "Plugins",
    summary = "List plugins",
    responses(
        (status = 200, description = "Success", body = Vec<PluginInfoDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn list_plugins(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginInfoDto>>, ApiError> {
    let rows = state.db.list_plugins().await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(plugin_info(&state, row, auth.user.is_admin).await);
    }
    Ok(Json(out))
}

fn require_admin(auth: &AuthUser) -> Result<(), ApiError> {
    if auth.user.is_admin { Ok(()) } else { Err(ApiError::Forbidden) }
}

async fn plugin_row(state: &AppState, plugin_id: &str) -> Result<PluginRow, ApiError> {
    state
        .db
        .get_plugin(plugin_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Plugin {plugin_id} not found")))
}

#[utoipa::path(
    post,
    path = "/Plugins/{plugin_id}/{version}/Enable",
    tag = "Plugins",
    summary = "Enable a plugin",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn enable_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    state.db.set_plugin_error(&row.id, "Active", None).await?;
    if let Err(e) = state.plugins.start(&row.id).await {
        tracing::warn!(plugin = %row.name, error = %e, "enabled plugin did not start");
    }
    state.sync_plugin_tasks().await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Plugins/{plugin_id}/{version}/Disable",
    tag = "Plugins",
    summary = "Disable a plugin",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn disable_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    state.db.set_plugin_status(&row.id, "Disabled").await?;
    state.plugins.stop(&row.id).await;
    state.sync_plugin_tasks().await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/Plugins/{plugin_id}/{version}",
    tag = "Plugins",
    summary = "Uninstall a plugin version",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn uninstall_plugin_version(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    uninstall(auth, state, plugin_id).await
}

#[utoipa::path(
    delete,
    path = "/Plugins/{plugin_id}",
    tag = "Plugins",
    summary = "Uninstall a plugin",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn uninstall_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    uninstall(auth, state, plugin_id).await
}

/// Stops a user-installed plugin and deletes its row, its data and its folder. The folder is
/// deleted only when it lies inside `appData/plugins`.
async fn uninstall(auth: AuthUser, state: AppState, plugin_id: String) -> Result<StatusCode, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    if row.source != "user" {
        return Err(ApiError::BadRequest("bundled plugins cannot be uninstalled".into()));
    }
    state.plugins.stop(&row.id).await;
    state.sync_plugin_tasks().await;
    state.db.delete_plugin(&row.id).await?;
    let data = state.data_dir.join("plugin-data").join(normalize_id(&row.id));
    let _ = std::fs::remove_dir_all(&data);
    if let Some(dir) = row.dir_path.as_deref().and_then(|d| std::fs::canonicalize(d).ok())
        && let Ok(user_root) = std::fs::canonicalize(state.data_dir.join("plugins"))
        && dir.starts_with(&user_root)
        && dir != user_root
        && let Err(e) = std::fs::remove_dir_all(&dir)
    {
        tracing::warn!(dir = %dir.display(), error = %e, "cannot delete the plugin folder");
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The manifest's defaults overlaid with the stored settings, secrets masked.
#[utoipa::path(
    get,
    path = "/Plugins/{plugin_id}/Configuration",
    tag = "Plugins",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn get_plugin_config(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    let fields = manifest_of(&row).map(|m| m.settings).unwrap_or_default();
    let stored: Value = serde_json::from_str(&row.config_json).unwrap_or_else(|_| json!({}));
    let mut effective = Map::new();
    for f in &fields {
        if let Some(d) = &f.default {
            effective.insert(f.key.clone(), d.clone());
        }
    }
    if let Value::Object(stored) = stored {
        effective.extend(stored.into_iter().filter(|(_, v)| !v.is_null()));
    }
    Ok(Json(mask_secrets(&fields, &Value::Object(effective))))
}

fn settings_errors(errors: impl IntoIterator<Item = (String, String)>) -> Response {
    let errors: Map<String, Value> = errors.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
    (StatusCode::BAD_REQUEST, Json(json!({ "Errors": errors }))).into_response()
}

#[utoipa::path(
    post,
    path = "/Plugins/{plugin_id}/Configuration",
    tag = "Plugins",
    summary = "Save a plugin's settings",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 204, description = "Saved"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn update_plugin_config(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    let fields = manifest_of(&row).map(|m| m.settings).unwrap_or_default();
    let stored: Value = serde_json::from_str(&row.config_json).unwrap_or_else(|_| json!({}));
    let merged = merge_secrets(&fields, &stored, &body);
    let valid = match validate_settings(&fields, &merged) {
        Ok(v) => Value::Object(v),
        Err(errors) => return Ok(settings_errors(errors)),
    };
    match state.plugins.configure(&row.id, valid).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(HostError::Rejected(fields)) => Ok(settings_errors(fields)),
        Err(e) => Err(ApiError::BadGateway(e.to_string())),
    }
}

#[utoipa::path(
    get,
    path = "/Plugins/{plugin_id}/Image",
    tag = "Plugins",
    summary = "Get a plugin's image",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn plugin_image(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
) -> Result<Response, ApiError> {
    auth.images_user(&state).await?;
    let row = plugin_row(&state, &plugin_id).await?;
    let path = image_path(&row, manifest_of(&row).as_ref())
        .ok_or_else(|| ApiError::NotFound("the plugin has no image".into()))?;
    let bytes = tokio::fs::read(&path).await.map_err(|e| ApiError::NotFound(e.to_string()))?;
    let mime = content_type(&path);
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}

fn content_type(path: &FsPath) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

#[utoipa::path(
    get,
    path = "/Plugins/{plugin_id}/Manifest",
    tag = "Plugins",
    summary = "Get a plugin's manifest",
    params(
        ("plugin_id" = String, Path, description = "Plugin id"),
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn plugin_manifest(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&auth)?;
    let row = plugin_row(&state, &plugin_id).await?;
    let manifest: Value = serde_json::from_str(&row.manifest_json).unwrap_or_else(|_| json!({}));
    Ok(Json(manifest))
}
