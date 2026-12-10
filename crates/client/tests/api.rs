//! Integration tests for the client's HTTP layer (the screens call exactly these functions).
//!
//! Starts the account service in-process and drives it through `client::api::Api`.
//! Run: `cargo test -p client -- --ignored` (needs the running stack + seed).

use std::time::{SystemTime, UNIX_EPOCH};

use account_service::{AppState, app};
use client::api::Api;
use common::auth::{JwtKeys, Role};
use common::db::connect;
use common::topology::Topology;

/// Starts the account service on a random local port.
///
/// **Inputs:** none. **Output:** its base URL.
async fn start_account_service() -> String {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 4).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app(AppState::new(global, JwtKeys::from_env(), topo)),
        )
        .await
        .unwrap()
    });
    url
}

/// Sign-up, login and the region list work through the client API; errors carry the server's message.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn client_signup_login_regions() {
    let url = start_account_service().await;
    let result = tokio::task::spawn_blocking(move || {
        let mut api = Api::new(&url);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let nick = format!("cl{:x}", nanos % 0xfff_ffff_ffff);
        let email = format!("{nick}@example.test");

        let created = api.register(&email, &nick, "client password").unwrap();
        assert_eq!(created.role, Role::Player);

        let err = api
            .register(&email, "OtherNick_1", "client password")
            .unwrap_err();
        assert!(err.contains("email is already registered"), "{err}");

        let err = api.login(&email, "wrong password").unwrap_err();
        assert!(err.contains("invalid email or password"), "{err}");
        assert!(api.token().is_none());

        let me = api.login(&email, "client password").unwrap();
        assert_eq!(me.nickname, nick);
        assert!(api.token().is_some());

        let regions = api.regions().unwrap();
        assert_eq!(
            regions.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["eu", "na"]
        );
        assert_eq!(
            api.game_url(&regions[1]),
            format!("{}:8082", url.rsplit_once(':').unwrap().0)
        );
    })
    .await;
    result.unwrap();
}
