//! The error type every service handler returns; it becomes an HTTP status plus `{"error": …}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// A handler error with its HTTP meaning.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 400: the request is malformed or breaks a validation rule.
    #[error("{0}")]
    BadRequest(String),
    /// 401: missing, invalid, expired or revoked credentials.
    #[error("{0}")]
    Unauthorized(String),
    /// 403: authenticated, but the role or account status doesn't allow this.
    #[error("{0}")]
    Forbidden(String),
    /// 404: the thing doesn't exist (or isn't visible to the caller).
    #[error("{0}")]
    NotFound(String),
    /// 409: conflicts with existing data (duplicate email or nickname, …).
    #[error("{0}")]
    Conflict(String),
    /// 422: valid request that the game rules reject (e.g. not enough gold).
    #[error("{0}")]
    Rejected(String),
    /// 503: a database node needed for this request is unavailable.
    #[error("{0}")]
    Unavailable(String),
    /// 500: an unexpected database error.
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

impl AppError {
    /// The HTTP status for this error.
    ///
    /// **Inputs:** `self`. **Output:** the status code.
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            AppError::Forbidden(_) => StatusCode::FORBIDDEN,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Rejected(_) => StatusCode::UNPROCESSABLE_ENTITY,
            AppError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Db(e) if is_unavailable(e) => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

/// Whether a database error means "node unreachable" rather than a bad query.
///
/// **Inputs:** `e` – sqlx error. **Output:** `true` for pool timeouts and I/O errors.
pub fn is_unavailable(e: &sqlx::Error) -> bool {
    matches!(
        e,
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) | sqlx::Error::PoolClosed
    )
}

/// The SQLSTATE code of a database error, if it has one (e.g. `23505` unique violation).
///
/// **Inputs:** `e`. **Output:** the 5-character code, or `None`.
pub fn sqlstate(e: &sqlx::Error) -> Option<String> {
    match e {
        sqlx::Error::Database(db) => db.code().map(|c| c.into_owned()),
        _ => None,
    }
}

/// The constraint a database error violated, if any (e.g. `account_login_email_key`).
///
/// **Inputs:** `e`. **Output:** the constraint name, or `None`.
pub fn constraint(e: &sqlx::Error) -> Option<String> {
    match e {
        sqlx::Error::Database(db) => db.constraint().map(str::to_string),
        _ => None,
    }
}

impl IntoResponse for AppError {
    /// Turns the error into a JSON response. Database driver details of 5xx errors are logged,
    /// not sent; `Unavailable` messages are written by the services and are sent as they are.
    ///
    /// **Inputs:** `self`. **Output:** the HTTP response.
    fn into_response(self) -> Response {
        let status = self.status();
        let message = if status.is_server_error() {
            tracing::error!(error = %self, "request failed");
            match self {
                // Written by the services themselves (no driver text): safe and useful to show.
                AppError::Unavailable(msg) => msg,
                _ if status == StatusCode::SERVICE_UNAVAILABLE => {
                    "database temporarily unavailable".to_string()
                }
                _ => "internal error".to_string(),
            }
        } else {
            self.to_string()
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}
