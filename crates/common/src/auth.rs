//! Authentication and authorisation rules (Part 1 §4.2, Table 1; SPEC Assumptions 3–4).
//!
//! - The account service signs an HS256 JWT at login; every service verifies it with the
//!   shared secret (`WOAH_JWT_SECRET`).
//! - Roles are ordered player < moderator < admin; each role has the rights of the one before.
//! - Staff actions on an account need a *strictly higher* role than the target's.

use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};

/// Token lifetime: long enough for a demo session.
pub const TOKEN_TTL_SECS: u64 = 8 * 3600;

/// Development secret, used when `WOAH_JWT_SECRET` is not set (documented in the README).
const DEV_SECRET: &str = "woah-dev-jwt-secret";

/// A user role, stored on `account_profile.role`. The derived order is the rights order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Player,
    Moderator,
    Admin,
}

impl Role {
    /// The role's name as stored in the database.
    ///
    /// **Inputs:** `self`. **Output:** `"player"`, `"moderator"` or `"admin"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Player => "player",
            Role::Moderator => "moderator",
            Role::Admin => "admin",
        }
    }

    /// Parses a role name from the database or a request.
    ///
    /// **Inputs:** `s` – role name. **Output:** the role, or `None` for an unknown name.
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "player" => Some(Role::Player),
            "moderator" => Some(Role::Moderator),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
}

/// Whether an actor may warn, mute, kick or ban a target (SPEC Decision 3).
///
/// **Inputs:** `actor_id`, `actor` – who acts and their role; `target_id`, `target` – the account
/// acted on and its role.
/// **Output:** `true` only if the actor's role is strictly higher and the target isn't the actor.
pub fn can_act_on(actor_id: i64, actor: Role, target_id: i64, target: Role) -> bool {
    actor_id != target_id && actor > target
}

/// The JWT payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Claims {
    /// account_id.
    pub sub: i64,
    /// Nickname at login time (display only).
    pub nick: String,
    /// Role at login time. Services re-check the current role in the database.
    pub role: Role,
    /// Issued-at, seconds since the Unix epoch (standard claim).
    pub iat: u64,
    /// Issued-at in milliseconds, compared with `account_profile.kicked_at` (kick, SPEC Decision 2).
    pub iat_ms: i64,
    /// Expiry, seconds since the Unix epoch (standard claim, checked on decode).
    pub exp: u64,
}

impl Claims {
    /// Builds claims for a fresh token that expires after [`TOKEN_TTL_SECS`].
    ///
    /// **Inputs:** `account_id`, `nick`, `role`. **Output:** the claims, issued now.
    pub fn new(account_id: i64, nick: &str, role: Role) -> Claims {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Claims {
            sub: account_id,
            nick: nick.to_string(),
            role,
            iat: now.as_secs(),
            iat_ms: now.as_millis() as i64,
            exp: now.as_secs() + TOKEN_TTL_SECS,
        }
    }
}

/// HS256 signing and verification keys derived from one shared secret.
#[derive(Clone)]
pub struct JwtKeys {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl JwtKeys {
    /// Creates keys from a secret.
    ///
    /// **Inputs:** `secret` – non-empty shared secret. **Output:** the keys.
    /// Panics on an empty secret (a configuration error caught at start-up).
    pub fn new(secret: &[u8]) -> JwtKeys {
        JwtKeys {
            encoding: EncodingKey::from_secret(secret).expect("JWT secret must not be empty"),
            decoding: DecodingKey::from_secret(secret).expect("JWT secret must not be empty"),
        }
    }

    /// Creates keys from `WOAH_JWT_SECRET`, or the documented dev secret if unset.
    ///
    /// **Inputs:** none besides the environment. **Output:** the keys.
    pub fn from_env() -> JwtKeys {
        let secret = std::env::var("WOAH_JWT_SECRET").unwrap_or_else(|_| DEV_SECRET.into());
        JwtKeys::new(secret.as_bytes())
    }

    /// Signs claims into a compact JWT.
    ///
    /// **Inputs:** `claims`. **Output:** the token string. **Errors:** a jsonwebtoken error.
    pub fn encode(&self, claims: &Claims) -> Result<String, jsonwebtoken::errors::Error> {
        encode(&Header::new(Algorithm::HS256), claims, &self.encoding)
    }

    /// Verifies a token's signature, algorithm and expiry, and returns its claims.
    ///
    /// **Inputs:** `token` – compact JWT.
    /// **Output:** the claims. **Errors:** a jsonwebtoken error for a bad signature, wrong
    /// algorithm, malformed token or expired token.
    pub fn decode(&self, token: &str) -> Result<Claims, jsonwebtoken::errors::Error> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        // Only `exp` here: jsonwebtoken expects a string `sub`, ours is the numeric account_id
        // (serde still requires it when deserializing `Claims`).
        validation.set_required_spec_claims(&["exp"]);
        decode::<Claims>(token, &self.decoding, &validation).map(|d| d.claims)
    }
}

/// Masks an email address for moderators (Part 1 §4.1): keeps the first character of the local
/// part and the domain.
///
/// **Inputs:** `email`. **Output:** e.g. `a***@woah.test`; `***` if there is no `@`.
pub fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) if !local.is_empty() => {
            let first: String = local.chars().take(1).collect();
            format!("{first}***@{domain}")
        }
        _ => "***".to_string(),
    }
}

/// Validates sign-up input (SPEC Assumption 3).
///
/// **Inputs:** `email`, `nickname`, `password` as typed.
/// **Output:** `Ok(())`, or `Err(message)` naming the first problem found.
pub fn validate_signup(email: &str, nickname: &str, password: &str) -> Result<(), String> {
    let email_ok = match email.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !email.chars().any(char::is_whitespace)
                && email.len() <= 254
        }
        None => false,
    };
    if !email_ok {
        return Err("email must look like name@example.com".into());
    }
    let nick_len = nickname.chars().count();
    if !(3..=16).contains(&nick_len)
        || !nickname
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err("nickname must be 3–16 letters, digits or _".into());
    }
    if password.chars().count() < 8 {
        return Err("password must be at least 8 characters".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Roles are ordered player < moderator < admin and round-trip through their names.
    #[test]
    fn role_order_and_names() {
        assert!(Role::Player < Role::Moderator && Role::Moderator < Role::Admin);
        for r in [Role::Player, Role::Moderator, Role::Admin] {
            assert_eq!(Role::parse(r.as_str()), Some(r));
        }
        assert_eq!(Role::parse("king"), None);
    }

    /// The strictly-higher rule: moderators act on players, admins on players and moderators.
    #[test]
    fn strictly_higher_rule() {
        use Role::*;
        assert!(can_act_on(1, Moderator, 2, Player));
        assert!(!can_act_on(1, Moderator, 2, Moderator));
        assert!(!can_act_on(1, Moderator, 2, Admin));
        assert!(can_act_on(1, Admin, 2, Moderator));
        assert!(can_act_on(1, Admin, 2, Player));
        assert!(!can_act_on(1, Admin, 2, Admin), "nobody acts on an admin");
        assert!(!can_act_on(1, Player, 2, Player));
        assert!(
            !can_act_on(7, Admin, 7, Moderator),
            "nobody acts on themselves"
        );
    }

    /// A token round-trips, and tampering, another secret or expiry are rejected.
    #[test]
    fn jwt_round_trip_and_rejections() {
        let keys = JwtKeys::new(b"test-secret");
        let claims = Claims::new(42, "Aria", Role::Moderator);
        let token = keys.encode(&claims).unwrap();
        assert_eq!(keys.decode(&token).unwrap(), claims);

        let mut bad = token.clone();
        bad.pop();
        bad.push(if token.ends_with('A') { 'B' } else { 'A' });
        assert!(keys.decode(&bad).is_err(), "tampered signature");
        assert!(
            JwtKeys::new(b"other").decode(&token).is_err(),
            "other secret"
        );

        let expired = Claims {
            exp: claims.iat - 10,
            ..claims
        };
        assert!(
            keys.decode(&keys.encode(&expired).unwrap()).is_err(),
            "expired"
        );
    }

    /// Emails are masked to the first letter and the domain.
    #[test]
    fn email_masking() {
        assert_eq!(mask_email("aria@woah.test"), "a***@woah.test");
        assert_eq!(mask_email("x@y.z"), "x***@y.z");
        assert_eq!(mask_email("broken"), "***");
    }

    /// Sign-up validation follows SPEC Assumption 3.
    #[test]
    fn signup_validation() {
        assert!(validate_signup("a@b.test", "Hero_01", "12345678").is_ok());
        assert!(validate_signup("a@b", "Hero_01", "12345678").is_err());
        assert!(validate_signup("a b@c.test", "Hero_01", "12345678").is_err());
        assert!(validate_signup("a@b.test", "ab", "12345678").is_err());
        assert!(validate_signup("a@b.test", "has space", "12345678").is_err());
        assert!(validate_signup("a@b.test", "Seventeen_chars_x", "12345678").is_err());
        assert!(validate_signup("a@b.test", "Hero_01", "1234567").is_err());
    }
}
