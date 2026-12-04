pub mod header;
pub mod password;

use jf_db::{Db, SessionRow, UserRow};
use rand::Rng;
use thiserror::Error;

pub use header::{parse_auth_header, ClientAuthInfo};
pub use password::{hash_password, verify_password};

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("user is disabled")]
    UserDisabled,
    #[error("unauthorized")]
    Unauthorized,
    #[error("password error: {0}")]
    Password(#[from] password::PasswordError),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn create_user(
    db: &Db,
    name: &str,
    password: &str,
    is_admin: bool,
) -> Result<UserRow, AuthError> {
    let hash = hash_password(password)?;
    let user = db.create_user(name, &hash, is_admin).await?;
    Ok(user)
}

pub async fn authenticate_by_name(
    db: &Db,
    username: &str,
    password: &str,
    client_info: &ClientAuthInfo,
) -> Result<(UserRow, SessionRow), AuthError> {
    let user = db
        .get_user_by_name(username)
        .await?
        .ok_or(AuthError::InvalidCredentials)?;

    if user.is_disabled {
        return Err(AuthError::UserDisabled);
    }
    if !verify_password(password, &user.password_hash) {
        return Err(AuthError::InvalidCredentials);
    }

    db.update_user_login(&user.id).await?;
    let token = generate_token();
    let client = if client_info.client.is_empty() {
        "Unknown Client"
    } else {
        &client_info.client
    };
    let device = if client_info.device.is_empty() {
        "Unknown Device"
    } else {
        &client_info.device
    };
    let device_id = if client_info.device_id.is_empty() {
        "unknown-device-id"
    } else {
        &client_info.device_id
    };
    let version = if client_info.version.is_empty() {
        "0.0.0"
    } else {
        &client_info.version
    };

    let session = db
        .create_session(&user.id, &token, client, device, device_id, version)
        .await?;
    let _ = db
        .add_activity_log(
            &format!("{} has logged in", user.name),
            "AuthenticationSucceeded",
            Some(&user.id),
            None,
            Some(client),
        )
        .await;
    let refreshed = db.get_user_by_id(&user.id).await?.unwrap_or(user);
    Ok((refreshed, session))
}

pub async fn authenticate_token(
    db: &Db,
    token: &str,
) -> Result<(UserRow, SessionRow), AuthError> {
    if let Some(session) = db.get_session_by_token(token).await? {
        let user = db
            .get_user_by_id(&session.user_id)
            .await?
            .ok_or(AuthError::Unauthorized)?;
        if user.is_disabled {
            return Err(AuthError::UserDisabled);
        }
        let _ = db.touch_session(&session.id).await;
        return Ok((user, session));
    }

    // Also accept valid admin API keys (matching Jellyfin ApiKey authentication)
    if let Some(api_key) = db.get_api_key(token).await? {
        let users = db.list_users().await?;
        if let Some(admin) = users.into_iter().find(|u| u.is_admin && !u.is_disabled) {
            let synthetic = SessionRow {
                id: format!("apikey-{}", api_key.app_name),
                token: api_key.access_token,
                user_id: admin.id.clone(),
                client: api_key.app_name,
                device_name: "API Key".to_string(),
                device_id: "api-key".to_string(),
                app_version: "1.0".to_string(),
                last_activity_date: chrono::Utc::now().to_rfc3339(),
                now_playing_item_id: None,
                position_ticks: 0,
                is_paused: false,
            };
            return Ok((admin, synthetic));
        }
    }

    Err(AuthError::Unauthorized)
}
