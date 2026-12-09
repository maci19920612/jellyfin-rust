use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use http::StatusCode;
use jf_db::PluginRow;
use serde::Serialize;
use serde_json::Value;

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Plugins", get(list_plugins))
        .route("/Plugins/{plugin_id}/{version}", delete(uninstall_plugin))
        .route("/Plugins/{plugin_id}/{version}/Enable", post(enable_plugin))
        .route("/Plugins/{plugin_id}/{version}/Disable", post(disable_plugin))
        .route(
            "/Plugins/{plugin_id}/Configuration",
            get(get_plugin_config).post(update_plugin_config),
        )
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct PluginInfoDto {
    name: String,
    version: String,
    id: String,
    description: String,
    status: String,
    can_uninstall: bool,
    has_image: bool,
}

impl From<PluginRow> for PluginInfoDto {
    fn from(r: PluginRow) -> Self {
        Self {
            name: r.name,
            version: r.version,
            id: r.id,
            description: r.description,
            status: r.status,
            can_uninstall: true,
            has_image: false,
        }
    }
}

async fn list_plugins(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginInfoDto>>, ApiError> {
    let rows = state.db.list_plugins().await?;
    Ok(Json(rows.into_iter().map(PluginInfoDto::from).collect()))
}

async fn enable_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    if !state.db.set_plugin_status(&plugin_id, "Active").await? {
        return Err(ApiError::NotFound(format!("Plugin {plugin_id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn disable_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    if !state.db.set_plugin_status(&plugin_id, "Disabled").await? {
        return Err(ApiError::NotFound(format!("Plugin {plugin_id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn uninstall_plugin(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((plugin_id, _version)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    if !state.db.delete_plugin(&plugin_id).await? {
        return Err(ApiError::NotFound(format!("Plugin {plugin_id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn get_plugin_config(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let plugins = state.db.list_plugins().await?;
    let norm = jf_db::normalize_id(&plugin_id);
    let plugin = plugins
        .into_iter()
        .find(|p| p.id == norm)
        .ok_or_else(|| ApiError::NotFound(format!("Plugin {plugin_id} not found")))?;
    let val: Value =
        serde_json::from_str(&plugin.config_json).unwrap_or(Value::Object(Default::default()));
    Ok(Json(val))
}

async fn update_plugin_config(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let plugins = state.db.list_plugins().await?;
    let norm = jf_db::normalize_id(&plugin_id);
    let mut plugin = plugins
        .into_iter()
        .find(|p| p.id == norm)
        .ok_or_else(|| ApiError::NotFound(format!("Plugin {plugin_id} not found")))?;
    plugin.config_json = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
    state.db.upsert_plugin(&plugin).await?;
    Ok(StatusCode::NO_CONTENT)
}
