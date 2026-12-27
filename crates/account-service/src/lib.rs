//! Global account service (Part 1 §3.1 global layer, §4.2 authentication).
//!
//! Talks only to the global primary, or to its standby once that has been promoted
//! ([`common::cluster`]; this service decides when): it is the one place `account_login` (email, password hash)
//! lives. Endpoints:
//! - `POST /register` – sign-up (S1)
//! - `POST /login` – checks the Argon2 hash, returns a JWT (S1, Fig 1)
//! - `GET /me` – the caller's profile
//! - `GET /regions` – regions, realms and game-server ports for the client
//! - `GET /mod/accounts?nick=`, `GET /mod/accounts/{id}`, `POST /mod/accounts/{id}/{action}` –
//!   moderator lookup and warn/mute/unmute/kick (S3, Fig 3; see [`moderation`])
//! - `POST /admin/accounts/{id}/ban|unban`, `PUT /admin/accounts/{id}/role`,
//!   `DELETE /admin/accounts/{id}` – admin actions; deletion uses two-phase commit ([`delete`])

pub mod backup;
pub mod delete;
pub mod moderation;

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use common::api::{
    AccountInfo, LoginRequest, LoginResponse, RealmInfo, RegionInfo, RegisterRequest,
};
use common::auth::{Claims, JwtKeys, Role, mask_email, validate_signup};
use common::cluster::{Cluster, Watch};
use common::error::{AppError, constraint};
use common::extract::{AuthState, AuthUser};
use common::password::{hash_password, verify_password};
use common::topology::{Network, Topology};
use sqlx::PgPool;

/// Shared state of the account service.
#[derive(Clone)]
pub struct AppState {
    /// The global database.
    pub global: Arc<Cluster>,
    pub jwt: JwtKeys,
    pub topo: Arc<Topology>,
    /// Failure injection for tests (`WOAH_TEST_HOOKS=1`), e.g. `?fail_prepare=` on deletion.
    pub test_hooks: bool,
}

impl AppState {
    /// Bundles the service state. The database is connected on first use.
    ///
    /// **Inputs:** `jwt` – signing keys; `topo` – topology; environment `WOAH_TEST_HOOKS`.
    /// **Output:** the state. **Errors:** malformed connection URL.
    pub fn new(jwt: JwtKeys, topo: Topology) -> Result<AppState, sqlx::Error> {
        let global = &topo.global;
        Ok(AppState {
            global: Arc::new(Cluster::new(
                "global",
                &global.primary,
                &global.standby,
                10,
            )?),
            jwt,
            topo: Arc::new(topo),
            test_hooks: std::env::var("WOAH_TEST_HOOKS").is_ok_and(|v| v == "1"),
        })
    }

    /// Pool on the node that is the global primary now. **Inputs:** `self`. **Output:** the pool.
    pub fn db(&self) -> PgPool {
        self.global.primary().pool
    }
}

/// Background job: checks the global primary and has the standby take over when it fails.
///
/// **Inputs:** `global`; `every` – pause between two checks. **Output:** never returns.
pub async fn watch(global: Arc<Cluster>, every: Duration) {
    let mut clock = tokio::time::interval(every);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        clock.tick().await;
        global.check(Watch::Promote).await;
    }
}

impl AuthState for AppState {
    /// The JWT keys. **Inputs:** `self`. **Output:** the keys.
    fn jwt(&self) -> &JwtKeys {
        &self.jwt
    }
    /// Profiles are read from the global primary. **Inputs:** `self`. **Output:** one pool.
    fn profile_pools(&self) -> Vec<PgPool> {
        vec![self.db()]
    }
}

/// Builds the router with every endpoint.
///
/// **Inputs:** `state`. **Output:** the axum [`Router`], ready to serve.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/me", get(me))
        .route("/regions", get(regions))
        .route("/mod/accounts", get(moderation::search))
        .route("/mod/accounts/{id}", get(moderation::open))
        .route("/mod/accounts/{id}/{action}", post(moderation::act))
        .route("/admin/accounts/{id}", delete(delete::delete))
        .route("/admin/accounts/{id}/role", put(moderation::change_role))
        .route("/admin/accounts/{id}/{action}", post(moderation::act))
        .with_state(state)
}

/// Liveness check. **Inputs:** none. **Output:** `"ok"`.
async fn health() -> &'static str {
    "ok"
}

/// Writes an audit row about a login on the global primary (Part 1 §4.1). Failures are logged, not
/// returned, so auditing never hides the real result of a request. It doesn't wait for the
/// synchronous standby either: while that one is away, people can still log in.
///
/// **Inputs:** `pool`; `actor` / `target` – account ids (either may be unknown); `action`; `detail`.
/// **Output:** none.
pub async fn audit(
    pool: &PgPool,
    actor: Option<i64>,
    action: &str,
    target: Option<i64>,
    detail: &str,
) {
    let write = async {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL synchronous_commit = local")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, $2, $3, $4)",
        )
        .bind(actor)
        .bind(action)
        .bind(target)
        .bind(detail)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    };
    if let Err(e) = write.await {
        tracing::warn!(error = %e, action, "audit write failed");
    }
}

/// `POST /register`: creates an account (both vertical fragments) in one transaction.
///
/// **Inputs:** JSON [`RegisterRequest`].
/// **Output:** 201 with the new [`AccountInfo`] (role `player`).
/// **Errors:** 400 invalid input; 409 duplicate email or nickname.
async fn register(
    State(st): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AccountInfo>), AppError> {
    let email = req.email.trim().to_lowercase();
    let nickname = req.nickname.trim().to_string();
    validate_signup(&email, &nickname, &req.password).map_err(AppError::BadRequest)?;
    let password = req.password.clone();
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?
        .map_err(AppError::BadRequest)?;

    let mut tx = st.db().begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO account_profile (nickname) VALUES ($1) RETURNING account_id",
    )
    .bind(&nickname)
    .fetch_one(&mut *tx)
    .await
    .map_err(duplicate_to_conflict)?;
    sqlx::query("INSERT INTO account_login (account_id, email, password_hash) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(&email)
        .bind(&hash)
        .execute(&mut *tx)
        .await
        .map_err(duplicate_to_conflict)?;
    sqlx::query(
        "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, 'signup', $1, $2)",
    )
    .bind(id)
    .bind(mask_email(&email))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    tracing::info!(account_id = id, %nickname, "account created");
    Ok((
        StatusCode::CREATED,
        Json(AccountInfo {
            account_id: id,
            nickname,
            role: Role::Player,
            status: "active".into(),
        }),
    ))
}

/// Maps unique violations on email or nickname to 409 Conflict.
///
/// **Inputs:** `e` – the database error. **Output:** the matching [`AppError`].
fn duplicate_to_conflict(e: sqlx::Error) -> AppError {
    match constraint(&e).as_deref() {
        Some("account_login_email_key") => AppError::Conflict("email is already registered".into()),
        Some("account_profile_nickname_key") => AppError::Conflict("nickname is taken".into()),
        _ => AppError::Db(e),
    }
}

/// A hash to check when no account has the email. The login is refused whatever the result.
static NOBODYS_HASH: LazyLock<String> =
    LazyLock::new(|| hash_password("nobody").unwrap_or_default());

/// `POST /login`: verifies email and password against the global primary and issues a JWT.
/// Every attempt is audited (`login`, `login_failed`, `login_banned`).
///
/// **Inputs:** JSON [`LoginRequest`].
/// **Output:** 200 with a [`LoginResponse`] (token + profile).
/// **Errors:** 401 unknown email or wrong password (same message for both); 403 banned account.
async fn login(
    State(st): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, AppError> {
    let email = req.email.trim().to_lowercase();
    let row = sqlx::query_as::<_, (i64, String, String, String, String)>(
        "SELECT p.account_id, p.nickname, p.role, p.status, l.password_hash
           FROM account_login l JOIN account_profile p USING (account_id)
          WHERE l.email = $1",
    )
    .bind(&email)
    .fetch_optional(&st.db())
    .await?;
    let invalid = || AppError::Unauthorized("invalid email or password".into());

    // An unknown email costs a password check too, or the shorter time would give it away.
    let (password, hash) = (req.password.clone(), row.as_ref().map(|r| r.4.clone()));
    let ok = tokio::task::spawn_blocking(move || {
        verify_password(&password, hash.as_deref().unwrap_or(&NOBODYS_HASH))
    })
    .await
    .unwrap_or(false);
    let Some((id, nickname, role, status, _)) = row else {
        audit(
            &st.db(),
            None,
            "login_failed",
            None,
            &format!("unknown email {}", mask_email(&email)),
        )
        .await;
        return Err(invalid());
    };
    if !ok {
        audit(&st.db(), None, "login_failed", Some(id), "wrong password").await;
        return Err(invalid());
    }
    if status == "banned" {
        audit(&st.db(), Some(id), "login_banned", Some(id), "").await;
        return Err(AppError::Forbidden("account is banned".into()));
    }
    let role = Role::parse(&role).ok_or_else(|| AppError::Forbidden("unknown role".into()))?;
    let token = st
        .jwt
        .encode(&Claims::new(id, &nickname, role))
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    audit(&st.db(), Some(id), "login", Some(id), "").await;
    Ok(Json(LoginResponse {
        token,
        account: AccountInfo {
            account_id: id,
            nickname,
            role,
            status,
        },
    }))
}

/// `GET /me`: the caller's current profile.
///
/// **Inputs:** bearer token. **Output:** [`AccountInfo`]. **Errors:** 401 / 403 from [`AuthUser`].
async fn me(user: AuthUser) -> Json<AccountInfo> {
    Json(AccountInfo {
        account_id: user.account_id,
        nickname: user.nickname,
        role: user.role,
        status: user.status,
    })
}

/// `GET /regions`: regions and realms for the region/realm selection screen (Fig 2).
/// Database node details stay server-side.
///
/// **Inputs:** none. **Output:** the list of [`RegionInfo`].
async fn regions(State(st): State<AppState>) -> Json<Vec<RegionInfo>> {
    Json(region_infos(&st.topo, &Network::from_env()))
}

/// Builds the client's view of the regions. With [`Network::Sites`] each region carries the
/// host of its site, where its game server runs.
///
/// **Inputs:** `topo` – topology; `net` – how this deployment is laid out.
/// **Output:** one [`RegionInfo`] per region, in file order.
fn region_infos(topo: &Topology, net: &Network) -> Vec<RegionInfo> {
    topo.regions
        .iter()
        .map(|r| RegionInfo {
            id: r.id.clone(),
            name: r.name.clone(),
            game_server_port: r.game_server_port,
            game_server_host: net.site_host(&r.id).map(str::to_owned),
            realms: r
                .realms
                .iter()
                .map(|realm| RealmInfo {
                    id: realm.id.clone(),
                    name: realm.name.clone(),
                    kind: realm.kind.clone(),
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::topology::parse_sites;

    /// Loads the repo's topology file.
    ///
    /// **Inputs:** none. **Output:** the [`Topology`].
    fn topo() -> Topology {
        Topology::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../topology.toml"
        )))
        .unwrap()
    }

    /// On one Docker host the client is not told a game-server host (it reuses the account
    /// service's); with sites, each region names the host of its own site.
    #[test]
    fn regions_name_their_game_server_host() {
        let local = region_infos(&topo(), &Network::Docker);
        assert_eq!(local[0].game_server_host, None);
        assert_eq!(local[1].game_server_port, 8082);

        let net = Network::Sites {
            here: "global".into(),
            hosts: parse_sites("global=192.168.1.61,eu=192.168.1.62,na=192.168.1.63"),
        };
        let split = region_infos(&topo(), &net);
        assert_eq!(split[0].game_server_host.as_deref(), Some("192.168.1.62"));
        assert_eq!(split[1].game_server_host.as_deref(), Some("192.168.1.63"));
    }
}
