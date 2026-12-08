//! Short-lived signed tokens that let a client fetch one item's media, or any image, by URL
//! without putting its session token in the URL.
//!
//! Format: `st1.<b64url(user_id|scope|exp)>.<b64url(HMAC-SHA256)>`. The MAC covers everything
//! before the last `.`, and `exp` is in Unix seconds.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use jf_db::{normalize_id, Db};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;

use crate::AuthError;

/// How long a token for one item lasts.
pub const ITEM_TOKEN_TTL: Duration = Duration::from_secs(21_600);
/// How long a token for every image lasts.
pub const IMAGES_TOKEN_TTL: Duration = Duration::from_secs(86_400);

const VERSION: &str = "st1";
/// Longer input is refused before it is decoded. Tokens the server mints are under 200 bytes.
const MAX_TOKEN_LEN: usize = 1024;
const SECRET_CONFIG_KEY: &str = "stream_token_secret";
const ITEM_PREFIX: &str = "item:";
const IMAGES: &str = "images";

/// What a token lets its holder fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamScope {
    /// The media of one item or Live TV channel, by id.
    Item(String),
    /// Every image its user may see.
    Images,
}

impl StreamScope {
    /// Whether this is the scope of the item `item_id`, comparing normalized ids.
    pub fn is_item(&self, item_id: &str) -> bool {
        matches!(self, Self::Item(id) if normalize_id(id) == normalize_id(item_id))
    }

    fn encode(&self) -> String {
        match self {
            Self::Item(id) => format!("{ITEM_PREFIX}{}", normalize_id(id)),
            Self::Images => IMAGES.to_string(),
        }
    }

    fn decode(raw: &str) -> Option<Self> {
        if raw == IMAGES {
            return Some(Self::Images);
        }
        let id = raw.strip_prefix(ITEM_PREFIX).filter(|id| !id.is_empty())?;
        Some(Self::Item(id.to_string()))
    }
}

/// What a valid token says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamClaims {
    pub user_id: String,
    pub scope: StreamScope,
    pub expires_at: SystemTime,
}

/// A token for `user_id` (a server-generated id, which never contains `|`) and `scope` that
/// expires `ttl` from now.
pub fn mint(secret: &[u8], user_id: &str, scope: &StreamScope, ttl: Duration) -> String {
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_add(ttl)
        .as_secs();
    let payload = format!("{user_id}|{}|{expires}", scope.encode());
    let head = format!("{VERSION}.{}", URL_SAFE_NO_PAD.encode(payload));
    let sig = URL_SAFE_NO_PAD.encode(sign(secret, &head));
    format!("{head}.{sig}")
}

/// The claims of `token` if `secret` signed it and it has not expired at `now`. `None` for
/// anything else, including input that is not a token at all.
pub fn verify(secret: &[u8], token: &str, now: SystemTime) -> Option<StreamClaims> {
    if token.len() > MAX_TOKEN_LEN {
        return None;
    }
    let mut parts = token.split('.');
    let (Some(version), Some(payload), Some(sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if version != VERSION {
        return None;
    }
    let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
    let head = &token[..version.len() + 1 + payload.len()];
    // Constant-time comparison.
    mac(secret, head).verify_slice(&sig).ok()?;

    let payload = String::from_utf8(URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let (user_id, rest) = payload.split_once('|')?;
    let (scope, expires) = rest.rsplit_once('|')?;
    if user_id.is_empty() || !expires.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let expires_at = UNIX_EPOCH.checked_add(Duration::from_secs(expires.parse().ok()?))?;
    if now >= expires_at {
        return None;
    }
    Some(StreamClaims {
        user_id: user_id.to_string(),
        scope: StreamScope::decode(scope)?,
        expires_at,
    })
}

/// The server's signing secret, from the config table. On first start (or if the stored value
/// is not a 32-byte secret) 32 bytes from the OS CSPRNG are stored there and returned.
pub async fn load_or_create_secret(db: &Db) -> Result<[u8; 32], AuthError> {
    if let Some(stored) = db.get_config(SECRET_CONFIG_KEY).await?
        && let Ok(bytes) = STANDARD.decode(stored)
        && let Ok(secret) = <[u8; 32]>::try_from(bytes.as_slice())
    {
        return Ok(secret);
    }
    let secret = generate_secret();
    db.set_config(SECRET_CONFIG_KEY, &STANDARD.encode(secret)).await?;
    Ok(secret)
}

/// A new signing secret: 32 bytes from the OS CSPRNG.
pub fn generate_secret() -> [u8; 32] {
    let mut secret = [0u8; 32];
    OsRng.fill_bytes(&mut secret);
    secret
}

fn mac(secret: &[u8], head: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts keys of any length");
    mac.update(head.as_bytes());
    mac
}

/// The HMAC-SHA256 of `head` under `secret`.
fn sign(secret: &[u8], head: &str) -> Vec<u8> {
    mac(secret, head).finalize().into_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

    /// `head` followed by the MAC `mint` would append to it.
    fn with_mac(head: &str) -> String {
        format!("{head}.{}", URL_SAFE_NO_PAD.encode(sign(SECRET, head)))
    }

    /// A validly signed token whose payload is `payload` verbatim.
    fn signed(version: &str, payload: &str) -> String {
        with_mac(&format!("{version}.{}", URL_SAFE_NO_PAD.encode(payload)))
    }

    fn in_secs(secs: u64) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + secs
    }

    #[test]
    fn mint_verify_roundtrip() {
        let scope = StreamScope::Item("ABCD-ef01".to_string());
        let token = mint(SECRET, "user1", &scope, Duration::from_secs(60));
        assert!(token.starts_with("st1."), "{token}");
        let now = SystemTime::now();
        let claims = verify(SECRET, &token, now).expect("valid token");
        assert_eq!(claims.user_id, "user1");
        assert_eq!(claims.scope, StreamScope::Item("abcdef01".to_string()));
        assert!(claims.scope.is_item("ABCDEF01") && claims.scope.is_item("abcd-ef01"));
        assert!(!claims.scope.is_item("abcdef02"));
        assert!(claims.expires_at > now && claims.expires_at <= now + Duration::from_secs(60));

        let images = mint(SECRET, "user1", &StreamScope::Images, IMAGES_TOKEN_TTL);
        let claims = verify(SECRET, &images, now).expect("valid token");
        assert_eq!(claims.scope, StreamScope::Images);
        assert!(!claims.scope.is_item("abcdef01"));
    }

    #[test]
    fn verify_rejects_expired_forged_and_tampered() {
        let scope = StreamScope::Item("abc".to_string());
        let token = mint(SECRET, "user1", &scope, Duration::from_secs(60));
        let later = SystemTime::now() + Duration::from_secs(61);
        assert_eq!(verify(SECRET, &token, later), None, "expired");
        let zero = mint(SECRET, "user1", &scope, Duration::ZERO);
        assert_eq!(verify(SECRET, &zero, SystemTime::now()), None, "ttl 0");
        assert_eq!(verify(b"another secret", &token, SystemTime::now()), None, "other secret");

        let (head, sig) = token.rsplit_once('.').unwrap();
        let forged = format!("{}.{sig}", head.replace("st1.", "st1.A"));
        assert_eq!(verify(SECRET, &forged, SystemTime::now()), None, "tampered payload");
        let other = mint(SECRET, "user1", &StreamScope::Images, Duration::from_secs(60));
        let (_, other_sig) = other.rsplit_once('.').unwrap();
        let swapped = format!("{head}.{other_sig}");
        assert_eq!(verify(SECRET, &swapped, SystemTime::now()), None, "swapped MAC");
    }

    #[test]
    fn verify_rejects_malformed_tokens() {
        let exp = in_secs(600);
        let well_formed = signed("st1", &format!("user1|images|{exp}"));
        assert!(verify(SECRET, &well_formed, SystemTime::now()).is_some());

        let (head, sig) = well_formed.rsplit_once('.').unwrap();
        let bad_utf8 = format!("st1.{}", URL_SAFE_NO_PAD.encode([0xff, 0xfe, b'|']));
        let cases = [
            // Not shaped like a token.
            String::new(),
            "st1".to_string(),
            "st1..".to_string(),
            "not a token".to_string(),
            head.to_string(),
            format!("{well_formed}.extra"),
            with_mac(&format!("{head}.extra")),
            // Bad base64, in the MAC or in a validly signed payload.
            format!("{head}.!!not-base64!!"),
            format!("{head}.{sig}=="),
            with_mac("st1.%%%"),
            with_mac(&bad_utf8),
            // Wrong version prefix.
            signed("st2", &format!("user1|images|{exp}")),
            signed("", &format!("user1|images|{exp}")),
            // Wrong field count or field values.
            signed("st1", &format!("user1|images|{exp}|x")),
            signed("st1", "user1|images"),
            signed("st1", &format!("|images|{exp}")),
            signed("st1", &format!("user1|movies|{exp}")),
            signed("st1", &format!("user1|item:|{exp}")),
            // Non-numeric or out-of-range expiry.
            signed("st1", "user1|images|soon"),
            signed("st1", "user1|images|-5"),
            signed("st1", "user1|images|"),
            signed("st1", "user1|images|99999999999999999999999"),
            signed("st1", &format!("user1|images|{}", u64::MAX)),
            // Oversized.
            format!("{well_formed}{}", "A".repeat(2048)),
        ];
        for token in &cases {
            assert_eq!(verify(SECRET, token, SystemTime::now()), None, "{token:?}");
        }
    }

    #[tokio::test]
    async fn secret_created_once_then_reused() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let first = load_or_create_secret(&db).await.unwrap();
        assert_ne!(first, [0u8; 32]);
        assert!(db.get_config("stream_token_secret").await.unwrap().is_some());
        assert_eq!(load_or_create_secret(&db).await.unwrap(), first);

        db.set_config("stream_token_secret", "short").await.unwrap();
        let replaced = load_or_create_secret(&db).await.unwrap();
        assert_ne!(replaced, first);
        assert_eq!(load_or_create_secret(&db).await.unwrap(), replaced);
    }
}
