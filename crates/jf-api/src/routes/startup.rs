use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};

use crate::client_ip::ClientIp;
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
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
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

/// Header carrying the setup token for remote wizard requests.
pub const SETUP_TOKEN_HEADER: &str = "x-jellyfin-setup-token";

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Local clients may use the wizard freely; remote ones need the setup token.
pub fn require_setup_access(
    state: &AppState,
    client: &ClientIp,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if client.is_local {
        return Ok(());
    }
    let Some(expected) = state.setup_token.as_deref() else {
        return Err(ApiError::Forbidden);
    };
    let provided = headers
        .get(SETUP_TOKEN_HEADER)
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if constant_time_eq(provided, expected.as_bytes()) {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

#[utoipa::path(
    get,
    path = "/Startup/Configuration",
    tag = "Startup",
    summary = "Get the setup wizard settings",
    responses(
        (status = 200, description = "Success", body = StartupConfigurationDto),
    ),
)]
async fn get_startup_config(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
) -> Result<Json<StartupConfigurationDto>, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
    Ok(Json(StartupConfigurationDto {
        u_i_culture: state.db.get_config("ui_culture").await?,
        metadata_country_code: state.db.get_config("metadata_country").await?,
        preferred_metadata_language: state.db.get_config("metadata_language").await?,
        server_name: state.db.get_config("server_name").await?,
    }))
}

#[utoipa::path(
    post,
    path = "/Startup/Configuration",
    tag = "Startup",
    summary = "Save the setup wizard settings",
    request_body = StartupConfigurationDto,
    responses(
        (status = 204, description = "Success"),
    ),
)]
async fn update_startup_config(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
    Json(body): Json<StartupConfigurationDto>,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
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

#[utoipa::path(
    get,
    path = "/Startup/FirstUser",
    tag = "Startup",
    summary = "Get the first user",
    responses(
        (status = 200, description = "Success", body = StartupUserDto),
    ),
)]
async fn get_first_user(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
) -> Result<Json<StartupUserDto>, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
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

#[utoipa::path(
    post,
    path = "/Startup/User",
    tag = "Startup",
    summary = "Create or update the first user",
    request_body = StartupUserDto,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 403, description = "Not allowed"),
    ),
)]
async fn update_startup_user(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
    Json(body): Json<StartupUserDto>,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
    let name = body
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::BadRequest("Username is required".to_string()))?;
    let password = body.password.unwrap_or_default();
    if password.is_empty() {
        return Err(ApiError::BadRequest("Password cannot be empty".to_string()));
    }

    let password_hash = jf_auth::hash_password_async(password).await?;
    let user = jf_db::UserRow {
        id: jf_model::new_id(),
        name,
        password_hash,
        is_admin: true,
        is_disabled: false,
        is_hidden: false,
        enable_all_folders: true,
        enabled_folders: "[]".to_string(),
        max_parental_rating: None,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_login_date: None,
        last_activity_date: None,
        display_missing_episodes: false,
    };
    // Atomic: only one request can create the first admin.
    if !state.db.create_first_admin(&user).await? {
        // An admin already exists; do not overwrite or add another.
        return Err(ApiError::Forbidden);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Startup/RemoteAccess",
    tag = "Startup",
    summary = "Save the remote access setting",
    responses(
        (status = 204, description = "Success"),
    ),
)]
async fn startup_remote_access(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Startup/Complete",
    tag = "Startup",
    summary = "Finish the setup wizard",
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
    ),
)]
async fn complete_startup(
    State(state): State<AppState>,
    client: ClientIp,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    ensure_wizard_open(&state).await?;
    require_setup_access(&state, &client, &headers)?;
    if !state.db.list_users().await?.iter().any(|u| u.is_admin) {
        return Err(ApiError::Conflict(
            "Create the first administrator before completing setup".to_string(),
        ));
    }
    state.db.set_config("startup_wizard_completed", "true").await?;
    Ok(StatusCode::NO_CONTENT)
}
