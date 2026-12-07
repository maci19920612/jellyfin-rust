use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PasswordError {
    #[error("password hashing failed: {0}")]
    Hash(String),
    #[error("password must not be empty")]
    Empty,
}

/// Argon2 hash of a discarded random password, made with the default parameters (a test
/// checks they still match). Sign-ins with no real hash to check verify against it, so they
/// cost as much as a wrong password; the result of that check is ignored.
pub(crate) const DUMMY_HASH: &str = concat!(
    "$argon2id$v=19$m=19456,t=2,p=1$oeAdb5nev31JWFfi/tLXKg$",
    "vL4o5yseqnBmhC5ZXPeTxk/B+65M38GJILcAGwwPdjc"
);

pub fn hash_password(password: &str) -> Result<String, PasswordError> {
    if password.is_empty() {
        return Err(PasswordError::Empty);
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PasswordError::Hash(e.to_string()))
}

pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    if stored_hash.is_empty() {
        return password.is_empty();
    }
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let hash = hash_password("s3cr3t!").unwrap();
        assert!(verify_password("s3cr3t!", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn empty_password_cannot_be_hashed() {
        assert!(matches!(hash_password(""), Err(PasswordError::Empty)));
    }

    #[test]
    fn dummy_hash_uses_the_default_parameters() {
        let dummy = PasswordHash::new(DUMMY_HASH).unwrap();
        let fresh_hash = hash_password("x").unwrap();
        let fresh = PasswordHash::new(&fresh_hash).unwrap();
        assert_eq!(dummy.algorithm, fresh.algorithm);
        assert_eq!(dummy.version, fresh.version);
        assert_eq!(dummy.params, fresh.params);
        assert!(!verify_password("", DUMMY_HASH));
    }

    #[test]
    fn empty_stored_hash_only_matches_empty_password() {
        assert!(verify_password("", ""));
        assert!(!verify_password("x", ""));
    }
}
