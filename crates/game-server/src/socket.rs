//! The 2D world's connections and loop (SPEC Decision 10).
//!
//! `GET /realms/{realm}/world` upgrades to a WebSocket. Three kinds of task work together:
//! - **one connection task per player** checks who it is, then passes inputs to the loop and
//!   updates to the player. It re-checks the account every 5 s, so a ban or kick ends the session.
//! - **one loop per realm** runs [`World::tick`] every [`TICK_MS`] and never waits for a database.
//! - **one saver per realm** writes positions to the realm primary, and keeps them for later while
//!   the database is down.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use common::error::AppError;
use common::extract::{AuthUser, authenticate};
use common::map::town;
use common::world_msg::{ClientMsg, ServerMsg, TICK_MS};
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::state::{AppState, RealmHandle};
use crate::tick::{Effect, Input, NewPlayer, World};

/// How often an open connection's account is checked again.
const RECHECK: Duration = Duration::from_secs(5);

/// Time a new connection has to say who it is.
const JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Most inputs accepted from one player per second; a person makes far fewer.
const MAX_INPUTS_PER_SECOND: u32 = 100;

/// Updates that may wait for a slow player before the connection is given up.
const OUTBOX: usize = 256;

/// Largest message a player may send, in bytes.
const MAX_MESSAGE: usize = 4096;

/// A message ready to send; `last` ends the session.
#[derive(Clone)]
struct Outgoing {
    text: Utf8Bytes,
    last: bool,
}

impl Outgoing {
    /// Encodes a message once, however many players get it.
    ///
    /// **Inputs:** `msg`. **Output:** the encoded message.
    fn new(msg: &ServerMsg) -> Outgoing {
        Outgoing {
            text: serde_json::to_string(msg)
                .expect("server messages are valid JSON")
                .into(),
            last: matches!(msg, ServerMsg::Closed { .. }),
        }
    }
}

/// One player's connection as the loop sees it.
struct Conn {
    /// Tells connections of the same character apart.
    id: u64,
    out: mpsc::Sender<Outgoing>,
}

/// What connection tasks send to the loop.
enum Event {
    Enter {
        player: NewPlayer,
        conn: Conn,
        source: String,
    },
    Leave {
        character_id: i64,
        conn: u64,
    },
    Message {
        character_id: i64,
        conn: u64,
        msg: ClientMsg,
    },
}

/// A realm's way into its world loop.
pub struct WorldHandle {
    events: mpsc::Sender<Event>,
    /// Taken by the loop when it starts.
    inbox: Mutex<Option<mpsc::Receiver<Event>>>,
}

impl WorldHandle {
    /// Creates the queue of a world whose loop isn't running yet.
    ///
    /// **Inputs:** none. **Output:** the handle.
    pub fn new() -> WorldHandle {
        let (events, inbox) = mpsc::channel(1024);
        WorldHandle {
            events,
            inbox: Mutex::new(Some(inbox)),
        }
    }
}

impl Default for WorldHandle {
    /// Same as [`WorldHandle::new`]. **Inputs:** none. **Output:** the handle.
    fn default() -> WorldHandle {
        WorldHandle::new()
    }
}

/// Starts the world loop of every realm that doesn't have one yet.
///
/// **Inputs:** `st`. **Output:** none; the loops run as tokio tasks.
pub fn start_worlds(st: &AppState) {
    for realm in st.realms_in_order() {
        if let Some(inbox) = realm.world.inbox.lock().expect("world inbox").take() {
            tokio::spawn(run_world(realm.clone(), inbox));
        }
    }
}

/// The loop of one realm's world.
///
/// **Inputs:** `realm`; `inbox` – events from the connections. **Output:** never returns.
async fn run_world(realm: Arc<RealmHandle>, mut inbox: mpsc::Receiver<Event>) {
    let (saver, positions) = mpsc::unbounded_channel();
    tokio::spawn(save_positions(realm.clone(), positions));
    let mut world = World::new(town());
    let mut conns: HashMap<i64, Conn> = HashMap::new();
    let mut clock = interval(Duration::from_millis(TICK_MS));
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut slowest = Duration::ZERO;
    loop {
        clock.tick().await;
        let started = Instant::now();
        let mut inputs = Vec::new();
        while let Ok(event) = inbox.try_recv() {
            inputs.extend(accept(&mut conns, event));
        }
        for effect in world.tick(inputs) {
            match effect {
                Effect::Players(players) => {
                    let msg = Outgoing::new(&ServerMsg::Players {
                        tick: world.ticks(),
                        players,
                    });
                    // A player who can't keep up loses the connection, not the others their tick.
                    conns.retain(|_, c| c.out.try_send(msg.clone()).is_ok());
                }
                Effect::Save(positions) => {
                    let _ = saver.send(positions);
                }
            }
        }
        slowest = slowest.max(started.elapsed());
        if world.ticks().is_multiple_of(60_000 / TICK_MS) {
            if !conns.is_empty() {
                tracing::info!(realm = %realm.realm.id, players = conns.len(), slowest_tick_us = slowest.as_micros(), "world");
            }
            slowest = Duration::ZERO;
        }
    }
}

/// Handles the connection side of an event.
///
/// **Inputs:** `conns` – connections by character; `event`.
/// **Output:** the input for the rules, or `None` if it came from a replaced connection.
fn accept(conns: &mut HashMap<i64, Conn>, event: Event) -> Option<Input> {
    let current = |conns: &HashMap<i64, Conn>, id: i64, conn: u64| {
        conns.get(&id).is_some_and(|c| c.id == conn)
    };
    match event {
        Event::Enter {
            player,
            conn,
            source,
        } => {
            let id = player.character_id;
            let _ = conn.out.try_send(Outgoing::new(&ServerMsg::Welcome {
                character_id: id,
                tick_ms: TICK_MS,
                source,
            }));
            if let Some(old) = conns.insert(id, conn) {
                let _ = old.out.try_send(Outgoing::new(&ServerMsg::Closed {
                    reason: "this character entered from another window".into(),
                }));
            }
            Some(Input::Enter(player))
        }
        Event::Leave { character_id, conn } => {
            // The connection may be gone already, dropped by the loop for being too slow.
            let gone = !conns.contains_key(&character_id);
            if !gone && !current(conns, character_id, conn) {
                return None;
            }
            conns.remove(&character_id);
            Some(Input::Leave(character_id))
        }
        Event::Message {
            character_id,
            conn,
            msg,
        } => {
            if !current(conns, character_id, conn) {
                return None;
            }
            match msg {
                ClientMsg::Walk { dir } => Some(Input::Walk(character_id, dir)),
                ClientMsg::Join { .. } => None,
            }
        }
    }
}

/// Writes positions to the realm primary, one batch at a time and in order. While the database is
/// down the newest position of each character is kept and tried again.
///
/// **Inputs:** `realm`; `inbox` – positions as `(character_id, x, y)`.
/// **Output:** returns when the world loop is gone and everything is written.
async fn save_positions(
    realm: Arc<RealmHandle>,
    mut inbox: mpsc::UnboundedReceiver<Vec<(i64, i32, i32)>>,
) {
    let mut waiting: HashMap<i64, (i32, i32)> = HashMap::new();
    loop {
        let batch = if waiting.is_empty() {
            inbox.recv().await
        } else {
            match timeout(Duration::from_secs(2), inbox.recv()).await {
                Ok(batch) => batch,
                Err(_) => Some(Vec::new()),
            }
        };
        let Some(batch) = batch else { return };
        waiting.extend(batch.into_iter().map(|(id, x, y)| (id, (x, y))));
        let ids: Vec<i64> = waiting.keys().copied().collect();
        let xs: Vec<i32> = waiting.values().map(|p| p.0).collect();
        let ys: Vec<i32> = waiting.values().map(|p| p.1).collect();
        // Rows are locked in character_id order, like trades do (Part 1 §4.3), so saving
        // positions can't deadlock with them.
        let saved = sqlx::query(
            "WITH locked AS (
                 SELECT character_id FROM character WHERE character_id = ANY($1)
                  ORDER BY character_id FOR UPDATE)
             UPDATE character c SET pos_x = p.x, pos_y = p.y
               FROM UNNEST($1::bigint[], $2::int[], $3::int[]) AS p(id, x, y), locked l
              WHERE c.character_id = p.id AND l.character_id = p.id",
        )
        .bind(&ids)
        .bind(&xs)
        .bind(&ys)
        .execute(&realm.primary().pool)
        .await;
        match saved {
            Ok(_) => waiting.clear(),
            Err(e) => {
                tracing::warn!(realm = %realm.realm.id, error = %e, "positions not saved; trying again");
            }
        }
    }
}

/// `GET /realms/{realm}/world`: opens the 2D world connection of one player.
///
/// **Inputs:** realm id; WebSocket upgrade. The first message must be [`ClientMsg::Join`].
/// **Output:** the upgraded connection. **Errors:** 404 realm not in this region.
pub async fn world(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    ws: WebSocketUpgrade,
) -> Result<Response, AppError> {
    let realm = st.realm(&realm)?;
    Ok(ws
        .max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| serve(st, realm, socket)))
}

/// Sends one message on a socket. **Inputs:** `ws`, `msg`. **Output:** `false` if it is gone.
async fn send(ws: &mut WebSocket, msg: Outgoing) -> bool {
    ws.send(Message::Text(msg.text)).await.is_ok()
}

/// Reads the join message and checks the token and the character.
///
/// **Inputs:** `st`, `realm`, `ws`.
/// **Output:** the session token, the character and the node it was read from.
/// **Errors:** 400 no join message; 401/403 token or account; 403 someone else's character;
/// 404 unknown character; 503 database down.
async fn admit(
    st: &AppState,
    realm: &RealmHandle,
    ws: &mut WebSocket,
) -> Result<(String, NewPlayer, String), AppError> {
    let first = timeout(JOIN_TIMEOUT, ws.recv()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else {
        return Err(AppError::BadRequest("no join message".into()));
    };
    let Ok(ClientMsg::Join {
        token,
        character_id,
    }) = serde_json::from_str(&text)
    else {
        return Err(AppError::BadRequest(
            "the first message must be a join".into(),
        ));
    };
    let user = authenticate(st, &token).await?;
    let primary = realm.primary();
    let row: Option<(i64, String, Option<i32>, Option<i32>)> = sqlx::query_as(
        "SELECT account_id, name, pos_x, pos_y FROM character WHERE character_id = $1",
    )
    .bind(character_id)
    .fetch_optional(&primary.pool)
    .await?;
    let (owner, name, x, y) = row.ok_or_else(|| {
        AppError::NotFound(format!("character {character_id} not found on this realm"))
    })?;
    if owner != user.account_id {
        return Err(AppError::Forbidden("not your character".into()));
    }
    let player = NewPlayer {
        character_id,
        name,
        saved: x.zip(y),
    };
    Ok((token, player, primary.name))
}

/// Why a session must end for good, if the error is the player's and not the database's.
///
/// **Inputs:** `e`. **Output:** the closing message, or `None` for a temporary problem.
fn refusal(e: &AppError) -> Option<Outgoing> {
    let status = e.status();
    status.is_client_error().then(|| {
        Outgoing::new(&ServerMsg::Closed {
            reason: e.to_string(),
        })
    })
}

/// Runs one player's connection until either side ends it.
///
/// If the database can't be read while a player enters, the connection is dropped without a
/// reason, and the client tries again.
///
/// **Inputs:** `st`, `realm`, `ws`. **Output:** none.
async fn serve(st: AppState, realm: Arc<RealmHandle>, mut ws: WebSocket) {
    static NEXT_CONN: AtomicU64 = AtomicU64::new(1);
    let (token, player, source) = match admit(&st, &realm, &mut ws).await {
        Ok(ok) => ok,
        Err(e) => {
            if let Some(msg) = refusal(&e) {
                send(&mut ws, msg).await;
            } else {
                tracing::warn!(error = %e, "could not let a player enter");
            }
            return;
        }
    };
    let character_id = player.character_id;
    let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    let (out, mut outbox) = mpsc::channel(OUTBOX);
    let events = &realm.world.events;
    let enter = Event::Enter {
        player,
        conn: Conn { id: conn, out },
        source,
    };
    if events.send(enter).await.is_err() {
        return;
    }
    if let Some(msg) = play(
        &st,
        &token,
        character_id,
        conn,
        events,
        &mut ws,
        &mut outbox,
    )
    .await
    {
        send(&mut ws, msg).await;
    }
    let _ = events.send(Event::Leave { character_id, conn }).await;
}

/// Passes messages between a player and the world loop.
///
/// **Inputs:** `st`; `token` – checked again every [`RECHECK`]; `character_id`, `conn` – who this
/// is; `events` – to the loop; `ws` – the player; `outbox` – from the loop.
/// **Output:** when the session ends, a last message to send, if any.
async fn play(
    st: &AppState,
    token: &str,
    character_id: i64,
    conn: u64,
    events: &mpsc::Sender<Event>,
    ws: &mut WebSocket,
    outbox: &mut mpsc::Receiver<Outgoing>,
) -> Option<Outgoing> {
    let mut recheck = interval(RECHECK);
    recheck.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut window = (Instant::now(), 0u32);
    loop {
        tokio::select! {
            out = outbox.recv() => {
                let msg = out?;
                if msg.last {
                    return Some(msg);
                }
                if !send(ws, msg).await {
                    return None;
                }
            }
            incoming = ws.recv() => {
                let text = match incoming? {
                    Ok(Message::Text(text)) => text,
                    Ok(Message::Close(_)) | Err(_) => return None,
                    Ok(_) => continue,
                };
                if window.0.elapsed() > Duration::from_secs(1) {
                    window = (Instant::now(), 0);
                }
                window.1 += 1;
                if window.1 > MAX_INPUTS_PER_SECOND {
                    return refusal(&AppError::BadRequest("too many inputs".into()));
                }
                let Ok(msg) = serde_json::from_str(&text) else {
                    return refusal(&AppError::BadRequest("unknown message".into()));
                };
                events.send(Event::Message { character_id, conn, msg }).await.ok()?;
            }
            _ = recheck.tick() => {
                let checked: Result<AuthUser, AppError> = authenticate(st, token).await;
                if let Some(msg) = checked.err().as_ref().and_then(refusal) {
                    return Some(msg);
                }
            }
        }
    }
}
