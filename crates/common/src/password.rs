//! Password hashing (Part 1 §4.1: only a salted hash is stored, never the password).
//!
//! Argon2id with the argon2 crate's default parameters and a random salt per call.

use argon2::{Argon2, PasswordHasher, PasswordVerifier};

/// Hashes a password with Argon2id and a fresh random salt.
///
/// **Inputs:** `password` – the plain-text password.
/// **Output:** the hash in PHC string format (`$argon2id$v=19$…`), safe to store.
/// **Errors:** a message if hashing fails (only for invalid parameters or an RNG failure).
pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Checks a password against a stored hash.
///
/// **Inputs:** `password` – what the user typed; `hash` – the stored PHC string.
/// **Output:** `true` only if the password matches; a malformed hash also gives `false`.
pub fn verify_password(password: &str, hash: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hash verifies its own password and rejects a wrong one.
    #[test]
    fn hash_then_verify() {
        let h = hash_password("woah-demo").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("woah-demo", &h));
        assert!(!verify_password("wrong", &h));
    }

    /// Each hash gets a fresh salt; a malformed stored hash never verifies.
    #[test]
    fn salts_differ_and_garbage_hash_fails() {
        assert_ne!(
            hash_password("same").unwrap(),
            hash_password("same").unwrap()
        );
        assert!(!verify_password("x", "not-a-hash"));
    }
}
