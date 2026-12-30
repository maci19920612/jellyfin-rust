use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, StatusCode};
use jf_db::ApiKeyRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::dto::{AuthenticationResultDto, QueryResult, SessionInfoDto, UserDto};
use crate::error::ApiError;
use crate::extractors::{extract_client_info, AuthUser};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Users/Public", get(public_users))
        .route("/Users/AuthenticateByName", post(authenticate_by_name))
        .route("/Sessions/Logout", post(logout))
        .route("/Users", get(list_users))
        .route("/Users/Me", get(get_me))
        .route("/Users/New", post(create_user))
        .route("/Users/{user_id}", get(get_user).delete(delete_user))
        .route("/Users/{user_id}/Policy", post(update_user_policy))
        .route("/Users/{user_id}/Password", post(update_user_password))
        .route(
            "/Users/{user_id}/Configuration",
            get(get_user_configuration).post(update_user_configuration),
        )
        .route("/Auth/Keys", get(list_api_keys).post(create_api_key))
        .route("/Auth/Keys/{key}", axum::routing::delete(revoke_api_key))
        .route("/Devices", get(list_devices).delete(delete_device))
        .route("/QuickConnect/Enabled", get(quick_connect_enabled))
        .route("/QuickConnect/Authorize", post(quick_connect_authorize))
        .route(
            "/DisplayPreferences/{display_preferences_id}",
            get(get_display_prefs).post(update_display_prefs),
        )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct AuthenticateByNameBody {
    #[serde(alias = "username")]
    username: String,
    #[serde(default, alias = "pw", alias = "password")]
    pw: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct CreateUserBody {
    #[serde(alias = "name")]
    name: String,
    #[serde(default, alias = "password")]
    password: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct UpdatePolicyBody {
    /// Absent keeps the stored value (here and in `is_disabled`), like the other fields.
    #[serde(default, alias = "isAdministrator")]
    is_administrator: Option<bool>,
    #[serde(default, alias = "isDisabled")]
    is_disabled: Option<bool>,
    #[serde(default, alias = "isHidden")]
    is_hidden: Option<bool>,
    #[serde(default, alias = "enableAllFolders")]
    enable_all_folders: Option<bool>,
    #[serde(default, alias = "enabledFolders")]
    enabled_folders: Option<Vec<String>>,
    /// Absent keeps the stored value, `null` clears it, a number sets it.
    #[serde(default, alias = "maxParentalRating", deserialize_with = "double_option")]
    max_parental_rating: Option<Option<i32>>,
}

fn double_option<'de, D>(de: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i32>::deserialize(de).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct UpdatePasswordBody {
    #[serde(default, alias = "currentPw")]
    current_pw: String,
    #[serde(default, alias = "newPw")]
    new_pw: String,
    #[serde(default, alias = "resetPassword")]
    reset_password: bool,
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct QuickConnectAuthorizeQuery {
    code: Option<String>,
}

#[derive(Debug, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct CreateKeyQuery {
    app: String,
}

#[derive(Debug, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DeleteDeviceQuery {
    id: String,
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DisplayPrefsQuery {
    client: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct DeviceInfoDto {
    id: String,
    name: String,
    app_name: String,
    app_version: String,
    last_user_id: String,
    date_last_activity: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct PublicUserDto {
    id: String,
    name: String,
    server_id: String,
}

#[utoipa::path(
    get,
    path = "/Users/Public",
    tag = "Users",
    summary = "List users shown on the sign-in page",
    responses(
        (status = 200, description = "Success", body = Vec<PublicUserDto>),
    ),
)]
async fn public_users(State(state): State<AppState>) -> Result<Json<Vec<PublicUserDto>>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let users = state.db.list_users().await?;
    Ok(Json(
        users
            .iter()
            .filter(|u| !u.is_disabled && !u.is_hidden)
            .map(|u| PublicUserDto {
                id: u.id.clone(),
                name: u.name.clone(),
                server_id: server_id.clone(),
            })
            .collect(),
    ))
}

#[utoipa::path(
    post,
    path = "/Users/AuthenticateByName",
    tag = "Users",
    summary = "Sign in with a user name and password",
    request_body = AuthenticateByNameBody,
    responses(
        (status = 200, description = "Success", body = AuthenticationResultDto),
    ),
)]
async fn authenticate_by_name(
    State(state): State<AppState>,
    client: crate::client_ip::ClientIp,
    headers: HeaderMap,
    Json(body): Json<AuthenticateByNameBody>,
) -> Result<Json<AuthenticationResultDto>, ApiError> {
    let client_info = extract_client_info(&headers, None);
    let (user, session) =
        jf_auth::authenticate_by_name(
            &state.db,
            &body.username,
            &body.pw,
            &client_info,
            &state.login_limiter,
            client.ip,
            client.is_local,
        )
        .await?;
    state.ws_hub.sessions_changed(&user.id);
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();

    Ok(Json(AuthenticationResultDto {
        user: UserDto::from_row(&user, &server_id),
        session_info: SessionInfoDto::from_rows(&session, &user, &server_id),
        access_token: session.token,
        server_id,
    }))
}

#[utoipa::path(
    post,
    path = "/Sessions/Logout",
    tag = "Sessions",
    summary = "Sign out",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn logout(auth: AuthUser, State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.db.delete_session_by_token(&auth.session.token).await?;
    state.ws_hub.sessions_changed(&auth.user.id);
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Users",
    tag = "Users",
    summary = "List users",
    responses(
        (status = 200, description = "Success", body = Vec<UserDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn list_users(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<UserDto>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let users = state.db.list_users().await?;
    Ok(Json(
        users.iter().map(|u| UserDto::from_row(u, &server_id)).collect(),
    ))
}

#[utoipa::path(
    get,
    path = "/Users/Me",
    tag = "Users",
    summary = "Get the signed-in user",
    responses(
        (status = 200, description = "Success", body = UserDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn get_me(auth: AuthUser, State(state): State<AppState>) -> Result<Json<UserDto>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    Ok(Json(UserDto::from_row(&auth.user, &server_id)))
}

#[utoipa::path(
    get,
    path = "/Users/{user_id}",
    tag = "Users",
    summary = "Get a user",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    responses(
        (status = 200, description = "Success", body = UserDto),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn get_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
) -> Result<Json<UserDto>, ApiError> {
    let norm_user_id = jf_db::normalize_id(&user_id);
    if auth.user.id != norm_user_id && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let user = state
        .db
        .get_user_by_id(&norm_user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("User {user_id} not found")))?;
    Ok(Json(UserDto::from_row(&user, &server_id)))
}

#[utoipa::path(
    post,
    path = "/Users/New",
    tag = "Users",
    summary = "Create a user",
    request_body = CreateUserBody,
    responses(
        (status = 200, description = "Success", body = UserDto),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn create_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreateUserBody>,
) -> Result<Json<UserDto>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let name = body.name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest("Username is required".to_string()));
    }
    if state.db.get_user_by_name(name).await?.is_some() {
        return Err(ApiError::Conflict(format!("User '{name}' already exists")));
    }
    let user = jf_auth::create_user(&state.db, name, &body.password, false).await?;
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    Ok(Json(UserDto::from_row(&user, &server_id)))
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/Policy",
    tag = "Users",
    summary = "Save a user's policy",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    request_body = UpdatePolicyBody,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn update_user_policy(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    Json(body): Json<UpdatePolicyBody>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let target = state
        .db
        .get_user_by_id(&user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("User {user_id} not found")))?;
    let is_admin = body.is_administrator.unwrap_or(target.is_admin);
    let is_disabled = body.is_disabled.unwrap_or(target.is_disabled);
    let is_hidden = body.is_hidden.unwrap_or(target.is_hidden);
    let enable_all_folders = body.enable_all_folders.unwrap_or(target.enable_all_folders);
    let enabled_folders = match body.enabled_folders {
        Some(ids) => {
            let known: std::collections::HashSet<String> = state
                .db
                .list_libraries()
                .await?
                .into_iter()
                .map(|l| l.id)
                .collect();
            let mut out: Vec<String> = Vec::new();
            for raw in ids {
                let id = jf_db::normalize_id(&raw);
                if !known.contains(&id) {
                    return Err(ApiError::BadRequest(format!("Unknown library {raw}")));
                }
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            out
        }
        None => target.enabled_folder_ids(),
    };
    let max_parental_rating = body.max_parental_rating.unwrap_or(target.max_parental_rating);
    let written = state
        .db
        .update_user_policy(
            &target.id,
            is_admin,
            is_disabled,
            is_hidden,
            enable_all_folders,
            &enabled_folders,
            max_parental_rating,
        )
        .await?;
    if !written {
        return Err(last_admin_conflict());
    }
    state.ws_hub.sessions_changed(&target.id);
    Ok(StatusCode::NO_CONTENT)
}

/// Refusal of a policy change or deletion that would leave no enabled administrator.
fn last_admin_conflict() -> ApiError {
    ApiError::Conflict("The server needs at least one enabled administrator".to_string())
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/Password",
    tag = "Users",
    summary = "Change a user's password",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    request_body = UpdatePasswordBody,
    responses(
        (status = 200, description = "A one-time password was set; it is returned once", body = serde_json::Value, example = json!({"OneTimePassword": "123456"})),
        (status = 204, description = "Password changed"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn update_user_password(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    Json(body): Json<UpdatePasswordBody>,
) -> Result<Response, ApiError> {
    let norm_user_id = jf_db::normalize_id(&user_id);
    if auth.user.id != norm_user_id && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let target = state
        .db
        .get_user_by_id(&norm_user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("User {user_id} not found")))?;

    if body.reset_password && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }

    // Require current password verification whenever changing one's own password (including admins)
    if !body.reset_password
        && auth.user.id == target.id
        && !jf_auth::verify_password_async(body.current_pw.clone(), target.password_hash.clone()).await
    {
        return Err(ApiError::BadRequest("Current password is incorrect".into()));
    }
    // A reset generates a one-time password that is returned once and never logged.
    let (next_pw, one_time) = if body.reset_password {
        let otp = jf_auth::generate_one_time_password();
        (otp.clone(), Some(otp))
    } else {
        jf_auth::validate_new_password(&body.new_pw)?;
        (body.new_pw.clone(), None)
    };
    let hash = jf_auth::hash_password_async(next_pw).await?;
    state.db.update_user_password(&target.id, &hash).await?;
    // Revoke other active sessions for this user upon password change/reset
    let keep = if auth.user.id == target.id {
        Some(auth.session.token.as_str())
    } else {
        None
    };
    let _ = state.db.delete_sessions_for_user(&target.id, keep).await;
    state.ws_hub.sessions_changed(&target.id);
    Ok(match one_time {
        Some(otp) => Json(json!({ "OneTimePassword": otp })).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

#[utoipa::path(
    delete,
    path = "/Users/{user_id}",
    tag = "Users",
    summary = "Delete a user",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn delete_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let target = state
        .db
        .get_user_by_id(&user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("User {user_id} not found")))?;
    if !state.db.delete_user(&target.id).await? {
        return Err(last_admin_conflict());
    }
    state.ws_hub.sessions_changed(&target.id);
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Auth/Keys",
    tag = "Auth",
    summary = "List API keys",
    responses(
        (status = 200, description = "Success", body = QueryResult<ApiKeyRow>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn list_api_keys(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<ApiKeyRow>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let items = state.db.list_api_keys().await?;
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

#[utoipa::path(
    post,
    path = "/Auth/Keys",
    tag = "Auth",
    summary = "Create an API key",
    params(
        CreateKeyQuery,
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn create_api_key(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<CreateKeyQuery>,
) -> Result<Json<Value>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    // Upstream answers 204; the full key is returned here once because only its hash is kept.
    let key = jf_auth::create_api_key(&state.db, &q.app).await?;
    Ok(Json(json!({ "AccessToken": key })))
}

/// Revokes a key given, in this order: the full key, its numeric row id (`Id` in
/// `GET /Auth/Keys`), or the masked value listed as `AccessToken`, which upstream clients
/// revoke by.
#[utoipa::path(
    delete,
    path = "/Auth/Keys/{key}",
    tag = "Auth",
    params(
        ("key" = String, Path, description = "API key"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn revoke_api_key(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let db = &state.db;
    let mut deleted = db.delete_api_key_by_hash(&jf_auth::hash_token(&value)).await?;
    if !deleted && let Ok(id) = value.parse::<i64>() {
        deleted = db.delete_api_key_by_id(id).await?;
    }
    if !deleted && db.delete_api_key_by_display(&value).await? > 1 {
        return Err(ApiError::BadRequest(
            "Several API keys are listed with this value; delete by Id".to_string(),
        ));
    }
    // A value that matches no key gets 204 as upstream.
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Devices",
    tag = "Devices",
    summary = "List devices",
    responses(
        (status = 200, description = "Success", body = QueryResult<DeviceInfoDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn list_devices(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<DeviceInfoDto>>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let sessions = state.db.list_sessions().await?;
    let items: Vec<DeviceInfoDto> = sessions
        .into_iter()
        .map(|s| DeviceInfoDto {
            id: s.device_id,
            name: s.device_name,
            app_name: s.client,
            app_version: s.app_version,
            last_user_id: s.user_id,
            date_last_activity: s.last_activity_date,
        })
        .collect();
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

#[utoipa::path(
    delete,
    path = "/Devices",
    tag = "Devices",
    summary = "Delete a device and sign it out",
    params(
        DeleteDeviceQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn delete_device(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DeleteDeviceQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.db.delete_device_sessions(&q.id).await?;
    state.ws_hub.all_sessions_changed();
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/QuickConnect/Enabled",
    tag = "QuickConnect",
    summary = "Whether Quick Connect is enabled",
    responses(
        (status = 200, description = "Success", body = bool),
    ),
)]
async fn quick_connect_enabled(State(state): State<AppState>) -> Result<Json<bool>, ApiError> {
    let enabled = state
        .db
        .get_config("quick_connect_enabled")
        .await?
        .as_deref()
        == Some("true");
    Ok(Json(enabled))
}

#[utoipa::path(
    post,
    path = "/QuickConnect/Authorize",
    tag = "QuickConnect",
    summary = "Authorize a Quick Connect code",
    params(
        QuickConnectAuthorizeQuery,
    ),
    responses(
        (status = 200, description = "Success", body = bool),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn quick_connect_authorize(
    _auth: AuthUser,
    Query(q): Query<QuickConnectAuthorizeQuery>,
) -> Result<Json<bool>, ApiError> {
    let code = q.code.unwrap_or_default();
    if code.trim().is_empty() {
        return Err(ApiError::BadRequest("Quick Connect code is required".into()));
    }
    Ok(Json(true))
}

#[utoipa::path(
    get,
    path = "/DisplayPreferences/{display_preferences_id}",
    tag = "DisplayPreferences",
    summary = "Get display preferences",
    params(
        ("display_preferences_id" = String, Path, description = "Display preferences id"),
        DisplayPrefsQuery,
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn get_display_prefs(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DisplayPrefsQuery>,
) -> Result<Json<Value>, ApiError> {
    let client = q.client.as_deref().unwrap_or("emby");
    if let Some(raw) = state
        .db
        .get_display_preferences(&id, &auth.user.id, client)
        .await?
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        return Ok(Json(val));
    }
    Ok(Json(json!({
        "Id": id,
        "Client": client,
        "CustomPrefs": {}
    })))
}

#[utoipa::path(
    post,
    path = "/DisplayPreferences/{display_preferences_id}",
    tag = "DisplayPreferences",
    summary = "Save display preferences",
    params(
        ("display_preferences_id" = String, Path, description = "Display preferences id"),
        DisplayPrefsQuery,
    ),
    request_body = serde_json::Value,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn update_display_prefs(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DisplayPrefsQuery>,
    Json(body): Json<Value>,
) -> Result<StatusCode, ApiError> {
    let client = q.client.as_deref().unwrap_or("emby");
    let raw = serde_json::to_string(&body).unwrap_or_else(|_| "{}".into());
    state
        .db
        .set_display_preferences(&id, &auth.user.id, client, &raw)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The user's own settings, or any user's for an admin.
async fn configuration_target(auth: &AuthUser, state: &AppState, user_id: &str) -> Result<jf_db::UserRow, ApiError> {
    let id = jf_db::normalize_id(user_id);
    if auth.user.id != id && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state
        .db
        .get_user_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("User {user_id} not found")))
}

#[utoipa::path(
    get,
    path = "/Users/{user_id}/Configuration",
    tag = "Users",
    summary = "Get a user's settings",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    responses(
        (status = 200, description = "Success", body = crate::dto::UserConfigurationDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn get_user_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
) -> Result<Json<crate::dto::UserConfigurationDto>, ApiError> {
    let user = configuration_target(&auth, &state, &user_id).await?;
    Ok(Json(crate::dto::UserDto::from_row(&user, "").configuration))
}

/// The settings this server stores; the client sends its whole configuration object.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct UserConfigurationBody {
    display_missing_episodes: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/Users/{user_id}/Configuration",
    tag = "Users",
    summary = "Save a user's settings",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    request_body = UserConfigurationBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn update_user_configuration(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    Json(body): Json<UserConfigurationBody>,
) -> Result<StatusCode, ApiError> {
    let user = configuration_target(&auth, &state, &user_id).await?;
    if let Some(on) = body.display_missing_episodes {
        state.db.set_user_display_missing_episodes(&user.id, on).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
