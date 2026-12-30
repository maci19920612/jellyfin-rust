pub mod header;
pub mod limiter;
pub mod password;
pub mod stream_token;

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use jf_db::{Db, SessionRow, UserRow};
use rand::Rng;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Semaphore;

pub use header::{parse_auth_header, ClientAuthInfo};
pub use limiter::LoginLimiter;
pub use password::{hash_password, verify_password};

/// Idle session expiration window (30 days).
const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 3600;
fn argon2_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(4)))
}

/// Computes a SHA-256 hex digest of a bearer token for safe storage in SQLite.
pub fn hash_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Rejects passwords that are empty or only whitespace.
pub fn validate_new_password(p: &str) -> Result<(), AuthError> {
    if p.trim().is_empty() {
        return Err(AuthError::InvalidPassword("Password cannot be empty"));
    }
    Ok(())
}

/// Length of generated one-time passwords.
const ONE_TIME_PASSWORD_LEN: usize = 16;
/// Alphanumerics without look-alike characters (0, O, 1, l, I).
const ONE_TIME_PASSWORD_ALPHABET: &[u8] =
    b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

/// Generates a random one-time password from an unambiguous alphabet.
pub fn generate_one_time_password() -> String {
    let mut rng = rand::thread_rng();
    (0..ONE_TIME_PASSWORD_LEN)
        .map(|_| ONE_TIME_PASSWORD_ALPHABET[rng.gen_range(0..ONE_TIME_PASSWORD_ALPHABET.len())] as char)
        .collect()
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
        .map_err(|e| match e {
            password::PasswordError::Empty => {
                AuthError::InvalidPassword("Password cannot be empty")
            }
            other => AuthError::from(other),
        })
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
    #[error("invalid password: {0}")]
    InvalidPassword(&'static str),
    #[error("user is disabled")]
    UserDisabled,
    #[error("unauthorized")]
    Unauthorized,
    #[error("too many login attempts; retry in {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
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

/// The stored display value of an API key: its first 4 characters + `…`.
fn mask_api_key(key: &str) -> String {
    let prefix: String = key.chars().take(4).collect();
    format!("{prefix}…")
}

/// Creates an API key and returns it. Only its hash and masked display value are stored, so
/// the full key cannot be retrieved again.
pub async fn create_api_key(db: &Db, app_name: &str) -> Result<String, AuthError> {
    let key = generate_token();
    db.create_api_key(app_name, &hash_token(&key), &mask_api_key(&key))
        .await?;
    Ok(key)
}

/// Hashes API keys that earlier versions stored in plain text and masks the stored value.
/// Idempotent; returns the number of keys hashed.
pub async fn ensure_api_keys_hashed(db: &Db) -> Result<u64, AuthError> {
    let mut hashed = 0;
    for row in db.list_unhashed_api_keys().await? {
        let key = &row.access_token;
        if db
            .set_api_key_hash(row.id, &hash_token(key), &mask_api_key(key))
            .await?
        {
            hashed += 1;
        }
    }
    Ok(hashed)
}

pub async fn create_user(
    db: &Db,
    name: &str,
    password: &str,
    is_admin: bool,
) -> Result<UserRow, AuthError> {
    validate_new_password(password)?;
    let hash = hash_password_async(password.to_string()).await?;
    let user = db.create_user(name, &hash, is_admin).await?;
    Ok(user)
}

pub async fn authenticate_by_name(
    db: &Db,
    username: &str,
    password: &str,
    client_info: &ClientAuthInfo,
    limiter: &LoginLimiter,
    client_ip: IpAddr,
    client_is_local: bool,
) -> Result<(UserRow, SessionRow), AuthError> {
    // Count the attempt before any work so concurrent bursts cannot overshoot.
    let ticket = limiter
        .try_begin(username, client_ip)
        .map_err(|r| AuthError::RateLimited {
            retry_after_secs: r.retry_after_secs,
        })?;

    let user = db.get_user_by_name(username).await?;
    // Unknown users and legacy accounts without a password are checked against a dummy hash,
    // so every attempt costs one Argon2 check and the response time does not reveal which
    // accounts exist (hidden ones included).
    let stored_hash = user
        .as_ref()
        .map(|u| u.password_hash.as_str())
        .filter(|h| !h.is_empty());
    let checked = stored_hash.unwrap_or(crate::password::DUMMY_HASH).to_string();
    let hash_matches = verify_password_async(password.to_string(), checked).await;
    let Some(user) = user else {
        return Err(AuthError::InvalidCredentials);
    };

    // Verify password BEFORE checking `is_disabled` to avoid username/disabled enumeration
    let password_ok = if user.password_hash.is_empty() {
        password.is_empty()
    } else {
        hash_matches
    };
    if !password_ok {
        return Err(AuthError::InvalidCredentials);
    }
    // Legacy accounts without a password may only sign in from this machine.
    // Same error as a wrong password so the account's state is not revealed.
    if user.password_hash.is_empty() && !client_is_local {
        return Err(AuthError::InvalidCredentials);
    }
    if user.is_disabled {
        return Err(AuthError::InvalidCredentials);
    }
    ticket.succeed();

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

/// The id that requests with the app's API key have as their session's, which isn't stored.
pub fn api_key_session_id(app_name: &str) -> String {
    format!("apikey-{app_name}")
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

    // Also accept valid admin API keys (matching Jellyfin ApiKey authentication), looked up
    // by hash only.
    if let Some(api_key) = db.get_api_key_by_hash(&hashed).await? {
        let users = db.list_users().await?;
        if let Some(admin) = users.into_iter().find(|u| u.is_admin && !u.is_disabled) {
            let synthetic = SessionRow {
                id: api_key_session_id(&api_key.app_name),
                // The key is never copied into the session: playlists and media URLs carry
                // stream tokens, and a stored key could end up in a response or a log.
                token: String::new(),
                user_id: admin.id.clone(),
                client: api_key.app_name,
                device_name: "API Key".to_string(),
                device_id: "api-key".to_string(),
                app_version: "1.0".to_string(),
                last_activity_date: Utc::now().to_rfc3339(),
                now_playing_item_id: None,
                position_ticks: 0,
                is_paused: false,
                audio_stream_index: None,
                subtitle_stream_index: None,
                media_source_id: None,
                play_method: None,
                last_playback_check_in: None,
                playback_item_id: None,
                playback_started_at: None,
                stop_requested_at: None,
                stop_taken_over_by: None,
                uses_socket: false,
            };
            return Ok((admin, synthetic));
        }
    }

    Err(AuthError::Unauthorized)
}
