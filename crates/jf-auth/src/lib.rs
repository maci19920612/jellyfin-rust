pub mod header;
pub mod password;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jf_db::{Db, SessionRow, UserRow};
use rand::Rng;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Semaphore;

pub use header::{parse_auth_header, ClientAuthInfo};
pub use password::{hash_password, verify_password};

/// Idle session expiration window (30 days).
const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 3600;
/// Maximum failed login attempts per username within the rate-limit window.
const LOGIN_MAX_FAILURES: u32 = 10;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);

fn argon2_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(4)))
}

/// Maximum entries retained in the in-memory login rate limiter.
const LOGIN_RATE_LIMIT_MAX_ENTRIES: usize = 10_000;

fn login_rate_limiter() -> &'static Mutex<HashMap<String, (u32, Instant)>> {
    static LIMITER: OnceLock<Mutex<HashMap<String, (u32, Instant)>>> = OnceLock::new();
    LIMITER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn check_login_rate_limit(key_hash: &str) -> Result<(), AuthError> {
    let map = login_rate_limiter().lock().unwrap();
    let now = Instant::now();
    if let Some((count, start)) = map.get(key_hash) {
        if now.duration_since(*start) <= LOGIN_WINDOW && *count >= LOGIN_MAX_FAILURES {
            return Err(AuthError::InvalidCredentials);
        }
    }
    Ok(())
}

fn record_login_failure(key_hash: &str) {
    let mut map = login_rate_limiter().lock().unwrap();
    let now = Instant::now();
    if map.len() >= 1024 {
        map.retain(|_, (_, start)| now.duration_since(*start) <= LOGIN_WINDOW);
    }
    if map.len() >= LOGIN_RATE_LIMIT_MAX_ENTRIES && !map.contains_key(key_hash) {
        // Evict oldest entry to keep memory strictly bounded
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, (_, start))| *start)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
    }
    let entry = map.entry(key_hash.to_string()).or_insert((0, now));
    if now.duration_since(entry.1) > LOGIN_WINDOW {
        *entry = (1, now);
    } else {
        entry.0 = entry.0.saturating_add(1);
    }
}

fn clear_login_failures(key_hash: &str) {
    let mut map = login_rate_limiter().lock().unwrap();
    map.remove(key_hash);
}

/// Computes a SHA-256 hex digest of a bearer token for safe storage in SQLite.
pub fn hash_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Offloads Argon2 password hashing to `spawn_blocking` behind a bounded semaphore.
pub async fn hash_password_async(password: String) -> Result<String, AuthError> {
    let _permit = argon2_semaphore()
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AuthError::Unauthorized)?;
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| AuthError::Unauthorized)?
        .map_err(AuthError::from)
}

/// Offloads Argon2 password verification to `spawn_blocking` behind a bounded semaphore.
pub async fn verify_password_async(password: String, stored_hash: String) -> bool {
    let Ok(_permit) = argon2_semaphore().clone().acquire_owned().await else {
        return false;
    };
    tokio::task::spawn_blocking(move || verify_password(&password, &stored_hash))
        .await
        .unwrap_or(false)
}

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
    let hash = hash_password_async(password.to_string()).await?;
    let user = db.create_user(name, &hash, is_admin).await?;
    Ok(user)
}

pub async fn authenticate_by_name(
    db: &Db,
    username: &str,
    password: &str,
    client_info: &ClientAuthInfo,
) -> Result<(UserRow, SessionRow), AuthError> {
    let rl_key = hash_token(&username.trim().to_ascii_lowercase());
    check_login_rate_limit(&rl_key)?;

    let Some(user) = db.get_user_by_name(username).await? else {
        record_login_failure(&rl_key);
        return Err(AuthError::InvalidCredentials);
    };

    // Verify password BEFORE checking `is_disabled` to avoid username/disabled enumeration
    if !verify_password_async(password.to_string(), user.password_hash.clone()).await {
        record_login_failure(&rl_key);
        return Err(AuthError::InvalidCredentials);
    }
    if user.is_disabled {
        record_login_failure(&rl_key);
        return Err(AuthError::InvalidCredentials);
    }
    clear_login_failures(&rl_key);

    db.update_user_login(&user.id).await?;
    let raw_token = generate_token();
    let stored_token_hash = hash_token(&raw_token);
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

    let mut session = db
        .create_session(&user.id, &stored_token_hash, client, device, device_id, version)
        .await?;
    // Return raw bearer token to caller while DB persists only its SHA-256 hash
    session.token = raw_token;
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
    let hashed = hash_token(token);
    if let Some(session) = db.get_session_by_token(&hashed).await? {
        if let Ok(last) = DateTime::parse_from_rfc3339(&session.last_activity_date) {
            let age_secs = Utc::now()
                .signed_duration_since(last.with_timezone(&Utc))
                .num_seconds();
            if age_secs > SESSION_IDLE_TTL_SECS {
                let _ = db.delete_session_by_token(&session.token).await;
                return Err(AuthError::Unauthorized);
            }
        }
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
                last_activity_date: Utc::now().to_rfc3339(),
                now_playing_item_id: None,
                position_ticks: 0,
                is_paused: false,
            };
            return Ok((admin, synthetic));
        }
    }

    Err(AuthError::Unauthorized)
}
