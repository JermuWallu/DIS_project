//! The `AuthUser` axum extractor: validates the bearer JWT and re-checks the account in the DB.
//!
//! Every protected endpoint takes an `AuthUser`. Checking the database on each request (not only
//! the token) means a ban, a kick or a role change takes effect immediately (Part 1 §4.2).

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sqlx::PgPool;

use crate::auth::{Claims, JwtKeys, Role};
use crate::error::AppError;

/// The authenticated caller, with role and status as currently stored in the database.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub account_id: i64,
    pub nickname: String,
    pub role: Role,
    /// `active`, `muted` or `banned` (banned never gets this far).
    pub status: String,
}

impl AuthUser {
    /// Requires at least the given role (Table 1).
    ///
    /// **Inputs:** `min` – lowest allowed role. **Output:** `Ok(())` or [`AppError::Forbidden`].
    pub fn require(&self, min: Role) -> Result<(), AppError> {
        if self.role >= min {
            Ok(())
        } else {
            Err(AppError::Forbidden(format!(
                "requires the {} role",
                min.as_str()
            )))
        }
    }
}

/// What a service must provide so `AuthUser` can be extracted from its state.
pub trait AuthState: Clone + Send + Sync + 'static {
    /// The JWT keys. **Inputs:** `self`. **Output:** the keys.
    fn jwt(&self) -> &JwtKeys;
    /// Pools to read `account_profile` from, tried in order (e.g. regional replica, then global
    /// primary for an account created moments ago). **Inputs:** `self`. **Output:** the pools.
    fn profile_pools(&self) -> Vec<PgPool>;
}

/// Reads the bearer token from the `Authorization` header.
///
/// **Inputs:** `parts` – request head. **Output:** the token, or `Unauthorized` if absent.
fn bearer(parts: &Parts) -> Result<&str, AppError> {
    parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::Unauthorized("missing bearer token".into()))
}

/// Loads `(nickname, role, status, kicked_at in ms)` for an account from the first pool that has it.
///
/// **Inputs:** `pools` – where to look, in order; `account_id`.
/// **Output:** the profile, or `None` if no pool has the account.
/// **Errors:** database errors from the last pool tried.
async fn load_profile(
    pools: &[PgPool],
    account_id: i64,
) -> Result<Option<(String, String, String, Option<i64>)>, AppError> {
    let mut last_err = None;
    for pool in pools {
        let row = sqlx::query_as::<_, (String, String, String, Option<i64>)>(
            "SELECT nickname, role, status,
                    (extract(epoch FROM kicked_at) * 1000)::bigint
               FROM account_profile WHERE account_id = $1",
        )
        .bind(account_id)
        .fetch_optional(pool)
        .await;
        match row {
            Ok(Some(r)) => return Ok(Some(r)),
            Ok(None) => last_err = None,
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        Some(e) => Err(AppError::Db(e)),
        None => Ok(None),
    }
}

/// Decides whether a valid token is still accepted, given the stored account state.
///
/// **Inputs:** `claims` – decoded token; `status` – stored status; `kicked_at_ms` – stored kick time.
/// **Output:** `Ok(())`, `Forbidden` for a banned account, `Unauthorized` for a token issued
/// before the last kick.
pub fn check_account_state(
    claims: &Claims,
    status: &str,
    kicked_at_ms: Option<i64>,
) -> Result<(), AppError> {
    if status == "banned" {
        return Err(AppError::Forbidden("account is banned".into()));
    }
    if let Some(kicked) = kicked_at_ms
        && claims.iat_ms <= kicked
    {
        return Err(AppError::Unauthorized(
            "session ended by a moderator; log in again".into(),
        ));
    }
    Ok(())
}

/// Checks a session token: it must be valid, and its account must still exist, not be banned and
/// not have been kicked after the token was issued.
///
/// **Inputs:** `state` – service state; `token` – JWT.
/// **Output:** the caller with the role and status now stored in the database.
/// **Errors:** 401 / 403 as described, 503 if the DB is down.
pub async fn authenticate<S: AuthState>(state: &S, token: &str) -> Result<AuthUser, AppError> {
    let claims = state
        .jwt()
        .decode(token)
        .map_err(|_| AppError::Unauthorized("invalid or expired token".into()))?;
    let (nickname, role, status, kicked) = load_profile(&state.profile_pools(), claims.sub)
        .await?
        .ok_or_else(|| AppError::Unauthorized("account no longer exists".into()))?;
    check_account_state(&claims, &status, kicked)?;
    let role = Role::parse(&role).ok_or_else(|| AppError::Forbidden("unknown role".into()))?;
    Ok(AuthUser {
        account_id: claims.sub,
        nickname,
        role,
        status,
    })
}

impl<S: AuthState> FromRequestParts<S> for AuthUser {
    type Rejection = AppError;

    /// Extracts the caller from the `Authorization` header with [`authenticate`].
    ///
    /// **Inputs:** `parts` – request head; `state` – service state.
    /// **Output:** the [`AuthUser`]. **Errors:** 401 / 403 as described, 503 if the DB is down.
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<AuthUser, AppError> {
        authenticate(state, bearer(parts)?).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Banned accounts are refused; tokens from before a kick are refused, later ones accepted.
    #[test]
    fn account_state_rules() {
        let mut c = Claims::new(1, "x", Role::Player);
        c.iat_ms = 1_000_000;
        assert!(check_account_state(&c, "active", None).is_ok());
        assert!(check_account_state(&c, "muted", None).is_ok());
        assert!(matches!(
            check_account_state(&c, "banned", None),
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            check_account_state(&c, "active", Some(1_000_500)),
            Err(AppError::Unauthorized(_))
        ));
        assert!(check_account_state(&c, "active", Some(999_000)).is_ok());
    }
}
