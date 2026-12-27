//! Shared helpers for the game-server integration tests.
//!
//! A [`Harness`] runs one regional game server in-process on a free port against the running
//! database stack. Tests create their own accounts and characters, so they never change the
//! seeded demo data and can run in parallel.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::api::{ChatMessage, ClusterGroup};
use common::auth::{Claims, JwtKeys, Role};
use common::backup::Vault;
use common::db::connect;
use common::map::town;
use common::packet::Picture;
use common::topology::Topology;
use common::world_client::WorldConn;
use common::world_msg::{Bond, ClientMsg, EntityView, PlayerView, Progress, SaveState, ServerMsg};
use game_server::{AppState, Options, app};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use sqlx::PgPool;

/// A running game server plus database handles for assertions.
pub struct Harness {
    pub base: String,
    pub http: Client,
    pub topo: Topology,
    pub global: PgPool,
    pub jwt: JwtKeys,
    pub state: AppState,
    /// Token used to enter with each character (see [`Harness::last_token`]).
    tokens: Mutex<HashMap<i64, String>>,
}

/// Starts the game server of a region with background jobs disabled.
///
/// **Inputs:** `region` – `eu` or `na`. **Output:** a [`Harness`].
pub async fn start(region: &str) -> Harness {
    start_with(region, test_options()).await
}

/// Server options for a test: no background jobs, and a folder of its own for backups.
///
/// **Inputs:** none. **Output:** the options.
pub fn test_options() -> Options {
    let dir = std::env::temp_dir().join(unique("woah-backups-", 40));
    Options {
        background_jobs: false,
        vault: Vault::new(dir, "test", 3),
        ..Options::default()
    }
}

/// Starts the game server of a region with explicit options.
///
/// **Inputs:** `region`; `opts` – server options. **Output:** a [`Harness`].
pub async fn start_with(region: &str, opts: Options) -> Harness {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 4).await.unwrap();
    let jwt = JwtKeys::from_env();
    let state = AppState::new(topo.clone(), region, jwt.clone(), opts).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = app(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    game_server::spawn_background_jobs(&state);
    Harness {
        base,
        http: Client::new(),
        topo,
        global,
        jwt,
        state,
        tokens: Mutex::new(HashMap::new()),
    }
}

/// A name no other test run uses: `prefix` + hex time, at most `max` characters.
///
/// **Inputs:** `prefix`, `max`. **Output:** the name.
pub fn unique(prefix: &str, max: usize) -> String {
    // Tests run in parallel and can read the same clock value, so add a counter.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) % 0x100;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let s = format!("{prefix}{n:02x}{:x}", nanos / 1000 % 0xff_ffff_ffff);
    s.chars().take(max).collect()
}

impl Harness {
    /// Creates a fresh account directly on the global primary and returns `(account_id, token)`.
    ///
    /// **Inputs:** `role`. **Output:** the new account id and a valid JWT for it.
    pub async fn account(&self, role: Role) -> (i64, String) {
        let nick = unique("t", 16);
        let id: i64 = sqlx::query_scalar(
            // Both vertical fragments, like a real sign-up (the login row is never used).
            "WITH p AS (INSERT INTO account_profile (nickname, role) VALUES ($1, $2) RETURNING account_id)
             INSERT INTO account_login (account_id, email, password_hash)
             SELECT account_id, $1 || '@test.invalid', 'not-a-hash' FROM p RETURNING account_id",
        )
        .bind(&nick)
        .bind(role.as_str())
        .fetch_one(&self.global)
        .await
        .unwrap();
        (id, self.token(id, &nick, role))
    }

    /// Signs a token for an account id. **Inputs:** `id`, `nick`, `role`. **Output:** the JWT.
    pub fn token(&self, id: i64, nick: &str, role: Role) -> String {
        self.jwt.encode(&Claims::new(id, nick, role)).unwrap()
    }

    /// Logs in a seeded account by nickname (token only; the account is not modified).
    ///
    /// **Inputs:** `nick`. **Output:** `(account_id, token)`.
    pub async fn seeded(&self, nick: &str) -> (i64, String) {
        let (id, role): (i64, String) =
            sqlx::query_as("SELECT account_id, role FROM account_profile WHERE nickname = $1")
                .bind(nick)
                .fetch_one(&self.global)
                .await
                .unwrap();
        (id, self.token(id, nick, Role::parse(&role).unwrap()))
    }

    /// Sends a request with an optional token and JSON body.
    ///
    /// **Inputs:** `method`, `path`, `token`, `body`. **Output:** `(status, json body or Null)`.
    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req.send().await.unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// GET shortcut. **Inputs:** `path`, `token`. **Output:** `(status, json)`.
    pub async fn get(&self, path: &str, token: &str) -> (StatusCode, Value) {
        self.call(reqwest::Method::GET, path, Some(token), None)
            .await
    }

    /// POST shortcut. **Inputs:** `path`, `token`, `body`. **Output:** `(status, json)`.
    pub async fn post(&self, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.call(reqwest::Method::POST, path, Some(token), Some(body))
            .await
    }

    /// Creates a character for a token on a realm and returns its id.
    ///
    /// **Inputs:** `realm`, `token`. **Output:** the new `character_id`.
    pub async fn character(&self, realm: &str, token: &str) -> i64 {
        let (s, body) = self
            .post(
                &format!("/realms/{realm}/characters"),
                token,
                serde_json::json!({"name": unique("C", 20)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        body["data"]["character_id"].as_i64().unwrap()
    }

    /// Pool on a realm's current primary node (from the topology).
    ///
    /// **Inputs:** `realm`. **Output:** a small pool.
    pub async fn realm_db(&self, realm: &str) -> PgPool {
        connect(&self.topo.realm(realm).unwrap().1.primary, 2)
            .await
            .unwrap()
    }

    /// Enters a realm's 2D world with a character over a WebSocket.
    ///
    /// **Inputs:** `realm`, `token`, `id` – character. **Output:** the open connection.
    pub fn enter(&self, realm: &str, token: &str, id: i64) -> Player {
        self.tokens.lock().unwrap().insert(id, token.to_string());
        Player {
            conn: WorldConn::open(&self.base, realm, token, id, || {}),
            town: RefCell::default(),
            names: RefCell::default(),
        }
    }

    /// Creates an account with a character and enters the town with it.
    ///
    /// **Inputs:** `realm`. **Output:** the player, already in the town.
    pub async fn someone(&self, realm: &str) -> Someone {
        let (account, token) = self.account(Role::Player).await;
        let id = self.character(realm, &token).await;
        let conn = self.enter(realm, &token, id);
        conn.wait_player(id, |_| true);
        Someone {
            account,
            token,
            id,
            conn,
        }
    }

    /// Puts a character on a tile (test setup; it must not be in the world).
    ///
    /// **Inputs:** `realm`, `id`, `at`. **Output:** none.
    pub async fn place(&self, realm: &str, id: i64, at: (i32, i32)) {
        sqlx::query("UPDATE character SET pos_x = $2, pos_y = $3 WHERE character_id = $1")
            .bind(id)
            .bind(at.0)
            .bind(at.1)
            .execute(&self.state.realm(realm).unwrap().primary().pool)
            .await
            .unwrap();
    }

    /// Enters the world on a skill's training tile and presses the action key.
    ///
    /// **Inputs:** `realm`, `token`, `id`, `skill`. **Output:** the connected player.
    pub async fn start_training(&self, realm: &str, token: &str, id: i64, skill: i16) -> Player {
        self.place(realm, id, town().training_tile(skill).unwrap())
            .await;
        let player = self.enter(realm, token, id);
        player.wait_player(id, |_| true);
        player.send(ClientMsg::Interact);
        player
    }

    /// Trains one session in the world and leaves again.
    ///
    /// **Inputs:** `realm`, `token`, `id`, `skill`. **Output:** what has changed.
    pub async fn train(&self, realm: &str, token: &str, id: i64, skill: i16) -> Progress {
        let player = self.start_training(realm, token, id, skill).await;
        player.wait_trained(skill)
    }

    /// The token last used to enter with a character. **Inputs:** `id`. **Output:** the token.
    pub fn last_token(&self, id: i64) -> String {
        self.tokens.lock().unwrap()[&id].clone()
    }
}

/// How long the helpers of [`Player`] wait before they fail the test.
const PATIENCE: Duration = Duration::from_secs(15);

/// A player connected to the 2D world.
pub struct Player {
    conn: WorldConn,
    /// Where everybody is, from the updates received so far.
    town: RefCell<Picture>,
    /// Everybody's name, by character.
    names: RefCell<HashMap<i64, String>>,
}

impl Player {
    /// The next message; what it says about players is remembered.
    ///
    /// **Inputs:** `time` – how long to wait. **Output:** the message, if one came.
    pub fn recv(&self, time: Duration) -> Option<ServerMsg> {
        let msg = self.conn.recv(time);
        match &msg {
            Some(ServerMsg::Players(update)) => {
                self.town.borrow_mut().apply(update);
            }
            Some(ServerMsg::People { here, left }) => {
                let mut names = self.names.borrow_mut();
                names.retain(|id, _| !left.contains(id));
                names.extend(here.iter().map(|p| (p.character_id, p.name.clone())));
            }
            // A new connection starts from the beginning.
            Some(ServerMsg::Welcome { .. }) => {
                self.town.take();
                self.names.take();
            }
            _ => {}
        }
        msg
    }

    /// How the updates have arrived. **Inputs:** none. **Output:** over UDP, lost, over TCP.
    pub fn ways(&self) -> (u64, u64, u64) {
        self.conn.counts.read()
    }

    /// Throws away everything that has arrived. **Inputs:** none. **Output:** none.
    pub fn skip(&self) {
        while self.recv(Duration::ZERO).is_some() {}
    }

    /// The names of everybody in the realm. **Inputs:** none. **Output:** the names, by character.
    pub fn names(&self) -> HashMap<i64, String> {
        self.names.borrow().clone()
    }

    /// Sends an input. **Inputs:** `msg`. **Output:** none.
    pub fn send(&self, msg: ClientMsg) {
        self.conn.send(msg);
    }

    /// Waits for a message that matches; other messages are skipped.
    ///
    /// **Inputs:** `want` – predicate. **Output:** the message. Panics after [`PATIENCE`].
    pub fn wait(&self, want: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
        let end = Instant::now() + PATIENCE;
        let mut last = None;
        while Instant::now() < end {
            if let Some(m) = self.recv(Duration::from_millis(100)) {
                if want(&m) {
                    return m;
                }
                last = Some(m);
            }
        }
        panic!("message did not arrive; last was {last:?}");
    }

    /// Waits until a player is seen in a certain state, or returns at once if they already are.
    ///
    /// **Inputs:** `id` – character; `want` – predicate. **Output:** the player as seen.
    pub fn wait_player(&self, id: i64, want: impl Fn(&PlayerView) -> bool) -> PlayerView {
        let end = Instant::now() + PATIENCE;
        loop {
            match self.seen(id) {
                Some(p) if want(&p) => return p,
                last => assert!(Instant::now() < end, "last seen: {last:?}"),
            }
            self.recv(Duration::from_millis(100));
        }
    }

    /// Where a player was seen last. **Inputs:** `id`. **Output:** the player, if they are there.
    pub fn seen(&self, id: i64) -> Option<PlayerView> {
        self.town.borrow().players.get(&id).cloned()
    }

    /// Collects every change seen for a while. **Inputs:** `time`. **Output:** the views, in order.
    pub fn drain_players(&self, time: Duration) -> Vec<PlayerView> {
        let end = Instant::now() + time;
        let mut out = Vec::new();
        while Instant::now() < end {
            if let Some(ServerMsg::Players(update)) = self.recv(Duration::from_millis(50)) {
                out.extend(update.players);
            }
        }
        out
    }

    /// Sends gold to a player and waits for the answer.
    ///
    /// **Inputs:** `to`, `amount`. **Output:** this player's gold afterwards, or the refusal.
    pub fn trade(&self, to: i64, amount: i64) -> Result<i64, String> {
        self.send(ClientMsg::Trade { to, amount });
        match self.wait(|m| match m {
            ServerMsg::Traded { to: t, .. } => *t == to,
            m => matches!(m, ServerMsg::Notice { .. }),
        }) {
            ServerMsg::Traded { gold, .. } => Ok(gold),
            ServerMsg::Notice { text } => Err(text),
            _ => unreachable!(),
        }
    }

    /// Says something in the realm chat and waits until it is stored and sent to everybody.
    ///
    /// **Inputs:** `body`. **Output:** the message as everybody gets it.
    pub fn say(&self, body: &str) -> ChatMessage {
        self.send(ClientMsg::Chat { body: body.into() });
        self.wait_chat(body.trim())
    }

    /// Waits for a chat message. **Inputs:** `body` – its text. **Output:** the message.
    pub fn wait_chat(&self, body: &str) -> ChatMessage {
        match self.wait(|m| matches!(m, ServerMsg::Chat { message } if message.body == body)) {
            ServerMsg::Chat { message } => message,
            _ => unreachable!(),
        }
    }

    /// Waits for a refusal. **Inputs:** `self`. **Output:** its text.
    pub fn wait_notice(&self) -> String {
        match self.wait(|m| matches!(m, ServerMsg::Notice { .. })) {
            ServerMsg::Notice { text } => text,
            _ => unreachable!(),
        }
    }

    /// Waits for a committed training session. **Inputs:** `skill`. **Output:** what has changed.
    pub fn wait_trained(&self, skill: i16) -> Progress {
        match self.wait(|m| matches!(m, ServerMsg::Trained { .. })) {
            ServerMsg::Trained { progress, .. } => {
                assert_eq!(progress.skill_id, skill);
                progress
            }
            _ => unreachable!(),
        }
    }

    /// Waits until an admin sees the realm's databases in a certain state.
    ///
    /// **Inputs:** `want` – predicate. **Output:** the state.
    pub fn wait_cluster(&self, want: impl Fn(&ClusterGroup) -> bool) -> ClusterGroup {
        match self.wait(|m| matches!(m, ServerMsg::Cluster { realm } if want(realm))) {
            ServerMsg::Cluster { realm } => realm,
            _ => unreachable!(),
        }
    }

    /// Waits until an admin sees a character's save get to a certain point.
    ///
    /// **Inputs:** `character` – whose; `want` – predicate. **Output:** the save's id and state.
    pub fn wait_save(&self, character: i64, want: impl Fn(&SaveState) -> bool) -> (u64, SaveState) {
        match self.wait(|m| {
            matches!(m, ServerMsg::Save { character_id, state, .. }
                if *character_id == character && want(state))
        }) {
            ServerMsg::Save { id, state, .. } => (id, state),
            _ => unreachable!(),
        }
    }

    /// Waits until the entities in the town are as wanted.
    ///
    /// **Inputs:** `want` – predicate. **Output:** the entities.
    pub fn wait_entities(&self, want: impl Fn(&[EntityView]) -> bool) -> Vec<EntityView> {
        match self.wait(|m| matches!(m, ServerMsg::Entities { entities } if want(entities))) {
            ServerMsg::Entities { entities } => entities,
            _ => unreachable!(),
        }
    }

    /// Waits for the server to end the session. **Inputs:** `self`. **Output:** the reason.
    pub fn wait_closed(&self) -> String {
        match self.wait(|m| matches!(m, ServerMsg::Closed { .. })) {
            ServerMsg::Closed { reason, .. } => reason,
            _ => unreachable!(),
        }
    }
}

/// A player in the town: account, session token, character and connection.
pub struct Someone {
    pub account: i64,
    pub token: String,
    pub id: i64,
    pub conn: Player,
}

impl Someone {
    /// The character's name. **Inputs:** `self`. **Output:** the name.
    pub fn name(&self) -> String {
        self.conn.names()[&self.id].clone()
    }

    /// Asks somebody for something. **Inputs:** `to`, `bond`. **Output:** none.
    pub fn ask(&self, to: &Someone, bond: Bond) {
        self.conn.wait_player(to.id, |_| true);
        let to = to.id;
        self.conn.send(ClientMsg::Ask { to, bond });
    }

    /// Answers a request. **Inputs:** `to` – who asked; `bond`; `accept`. **Output:** none.
    pub fn answer(&self, to: &Someone, bond: Bond, accept: bool) {
        let to = to.id;
        self.conn.send(ClientMsg::Answer { to, bond, accept });
    }

    /// Waits for the popup of a request. **Inputs:** `from`. **Output:** the name and the guild shown
    /// in it.
    pub fn wait_asked(&self, from: &Someone) -> (String, Option<String>) {
        match self
            .conn
            .wait(|m| matches!(m, ServerMsg::Asked { from: f, .. } if *f == from.id))
        {
            ServerMsg::Asked { name, guild, .. } => (name, guild),
            _ => unreachable!(),
        }
    }

    /// Waits for news about friends or the guild. **Inputs:** `with` – part of the text.
    /// **Output:** none.
    pub fn wait_news(&self, with: &str) {
        self.conn
            .wait(|m| matches!(m, ServerMsg::Social { text, .. } if text.contains(with)));
    }
}
