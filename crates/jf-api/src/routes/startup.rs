use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/Startup/Configuration",
            get(get_startup_config).post(update_startup_config),
        )
        .route("/Startup/FirstUser", get(get_first_user))
        .route("/Startup/User", post(update_startup_user))
        .route("/Startup/RemoteAccess", post(startup_remote_access))
        .route("/Startup/Complete", post(complete_startup))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StartupConfigurationDto {
    #[serde(alias = "uICulture", alias = "uiCulture")]
    pub u_i_culture: Option<String>,
    #[serde(alias = "metadataCountryCode")]
    pub metadata_country_code: Option<String>,
    #[serde(alias = "preferredMetadataLanguage")]
    pub preferred_metadata_language: Option<String>,
    #[serde(alias = "serverName")]
    pub server_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StartupUserDto {
    #[serde(alias = "name")]
    pub name: Option<String>,
    #[serde(alias = "password")]
    pub password: Option<String>,
}

async fn ensure_wizard_open(state: &AppState) -> Result<(), ApiError> {
    if state.db.is_startup_wizard_completed().await? {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

async fn get_startup_config(
    State(state): State<AppState>,
) -> Result<Json<StartupConfigurationDto>, ApiError> {
    ensure_wizard_open(&state).await?;
    Ok(Json(StartupConfigurationDto {
        u_i_culture: state.db.get_config("ui_culture").await?,
        metadata_country_code: state.db.get_config("metadata_country").await?,
        preferred_metadata_language: state.db.get_config("metadata_language").await?,
        server_name: state.db.get_config("server_name").await?,
    }))
}

async fn update_startup_config(
    State(state): State<AppState>,
    Json(body): Json<StartupConfigurationDto>,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    if let Some(culture) = body.u_i_culture {
        state.db.set_config("ui_culture", &culture).await?;
    }
    if let Some(country) = body.metadata_country_code {
        state.db.set_config("metadata_country", &country).await?;
    }
    if let Some(lang) = body.preferred_metadata_language {
        state.db.set_config("metadata_language", &lang).await?;
    }
    if let Some(name) = body.server_name
        && !name.trim().is_empty()
    {
        state.db.set_config("server_name", name.trim()).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn get_first_user(State(state): State<AppState>) -> Result<Json<StartupUserDto>, ApiError> {
    ensure_wizard_open(&state).await?;
    let users = state.db.list_users().await?;
    let name = users
        .into_iter()
        .next()
        .map(|u| u.name)
        .unwrap_or_else(|| "admin".to_string());
    Ok(Json(StartupUserDto {
        name: Some(name),
        password: None,
    }))
}

async fn update_startup_user(
    State(state): State<AppState>,
    Json(body): Json<StartupUserDto>,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    // Prevent overwriting or creating extra admin accounts once the first admin exists
    if state.db.list_users().await?.iter().any(|u| u.is_admin) {
        return Err(ApiError::Forbidden);
    }
    let name = body
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::BadRequest("Username is required".to_string()))?;
    let password = body.password.unwrap_or_default();
    if password.is_empty() {
        return Err(ApiError::BadRequest("Password cannot be empty".to_string()));
    }

    jf_auth::create_user(&state.db, &name, &password, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn startup_remote_access(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn complete_startup(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    state.db.set_config("startup_wizard_completed", "true").await?;
    Ok(StatusCode::NO_CONTENT)
}
