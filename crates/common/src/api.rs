//! Request and response bodies shared by the services and the egui client (JSON over HTTP).

use serde::{Deserialize, Serialize};

use crate::auth::Role;

/// `POST /register` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub nickname: String,
    pub password: String,
}

/// `POST /login` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// Public account data (the profile fragment of Account).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountInfo {
    pub account_id: i64,
    pub nickname: String,
    pub role: Role,
    /// `active`, `muted` or `banned`.
    pub status: String,
}

/// `POST /login` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub account: AccountInfo,
}

/// A realm as the client sees it (no database details).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// A region as the client sees it: where its game server listens and which realms it has.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegionInfo {
    pub id: String,
    pub name: String,
    pub game_server_port: u16,
    pub realms: Vec<RealmInfo>,
}

/// Every error response: `{"error": "..."}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}
