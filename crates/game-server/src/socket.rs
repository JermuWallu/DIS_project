//! The 2D world's connections and loop (SPEC Decision 10).
//!
//! `GET /realms/{realm}/world` upgrades to a WebSocket. It carries everything that must arrive;
//! where people are goes over UDP ([`crate::udp`]). These tasks work together:
//! - **one connection task per player** checks who it is, then passes inputs to the loop and
//!   updates to the player. It re-checks the account every 5 s, so a ban or kick ends the session.
//! - **one loop per realm** runs [`World::tick`] every [`TICK_MS`] and never waits for a database.
//! - **one entity reader per realm** gives the loop what stands in the town, again after every change
//!   by an admin.
//! - **one saver per realm** writes positions to the realm primary, and keeps them for later while
//!   the database is down.
//!
//! Admins also get the state of the realm's databases ([`ServerMsg::Cluster`]) and the progress of
//! every save ([`ServerMsg::Save`]), and nobody else does. While no admin is here, it isn't even
//! read. Moderators and admins who inspect a player also learn which account it belongs to.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use common::api::CharacterInfo;
use common::auth::Role;
use common::error::AppError;
use common::extract::{AuthUser, authenticate};
use common::map::town;
use common::world_msg::{Bond, ClientMsg, Progress, SaveKind, ServerMsg, TICK_MS};
use tokio::sync::{Notify, mpsc};
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::chat::store_chat;
use crate::failover::realm_group;
use crate::friends::{are_friends, run_answer, run_ask};
use crate::moderation::character_owner;
use crate::play::{Trade, TradeMode, trade_with_retry, train};
use crate::realms::{load_characters, public_character};
use crate::saves::Save;
use crate::state::{AppState, RealmHandle};
use crate::tick::{Effect, Input, NewPlayer, World};
use crate::udp::Route;
use crate::world::town_entities;

/// How often an open connection's account is checked again.
const RECHECK: Duration = Duration::from_secs(5);

/// How often the state of the realm's databases is read while an admin is in the town.
const WATCH_EVERY: Duration = Duration::from_millis(500);

/// How often the entities are read without a change on this server: after a restart of the database
/// or when another tool has changed them.
const ENTITIES_EVERY: Duration = Duration::from_secs(5);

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
    msg: Message,
    /// Length without the headers of WebSocket, TCP and IP.
    size: usize,
    last: bool,
}

impl Outgoing {
    /// Encodes a message once, however many players get it.
    ///
    /// **Inputs:** `msg`. **Output:** the encoded message.
    fn new(msg: &ServerMsg) -> Outgoing {
        let text = serde_json::to_string(msg).expect("server messages are valid JSON");
        Outgoing {
            size: text.len(),
            msg: Message::text(text),
            last: matches!(msg, ServerMsg::Closed { .. }),
        }
    }

    /// An update for the WebSocket. **Inputs:** `packet`. **Output:** the message.
    fn packet(packet: Vec<u8>) -> Outgoing {
        Outgoing {
            size: packet.len(),
            msg: Message::binary(packet),
            last: false,
        }
    }
}

/// Whose character is in the town.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visitor {
    pub account_id: i64,
    /// Of the character.
    pub name: String,
}

/// One player's connection as the loop sees it.
pub(crate) struct Conn {
    /// Tells connections of the same character apart.
    id: u64,
    who: Visitor,
    out: mpsc::Sender<Outgoing>,
    /// Admins may see the databases; staff see whose a character is.
    role: Role,
    /// The way for updates.
    route: Route,
    /// Bytes sent over the WebSocket since the last report in the log.
    sent: usize,
}

impl Conn {
    /// Puts a message into the player's queue. **Inputs:** `msg`. **Output:** `false` if it is full.
    fn queue(&mut self, msg: Outgoing) -> bool {
        self.sent += msg.size;
        self.out.try_send(msg).is_ok()
    }
}

/// What connection tasks and database jobs send to the loop.
pub(crate) enum Event {
    Enter {
        player: NewPlayer,
        conn: Conn,
        /// Sent back at once.
        welcome: ServerMsg,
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
    /// A player's packet came over UDP.
    Packet {
        character_id: i64,
        conn: u64,
        from: SocketAddr,
        /// The newest update that arrived there over UDP.
        tick: u64,
    },
    /// A database job has finished.
    Done {
        /// News for players, by character.
        replies: Vec<(i64, ServerMsg)>,
        /// For the rules, if they have to know.
        input: Option<Input>,
    },
    /// News about the realm's databases, for admins only.
    Admins(ServerMsg),
}

/// A realm's way into its world loop.
pub struct WorldHandle {
    events: mpsc::Sender<Event>,
    /// Taken by the loop when it starts.
    inbox: Mutex<Option<mpsc::Receiver<Event>>>,
    /// Admins in the town now.
    admins: AtomicUsize,
    /// An admin has changed an entity.
    entities: Notify,
    /// Who is in the town, by character; written by the loop.
    visitors: RwLock<HashMap<i64, Visitor>>,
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
            admins: AtomicUsize::new(0),
            entities: Notify::new(),
            visitors: RwLock::default(),
        }
    }

    /// Who a character in the town is. **Inputs:** `id`. **Output:** `None` if they aren't here.
    pub(crate) fn visitor(&self, id: i64) -> Option<Visitor> {
        self.visitors.read().expect("visitors").get(&id).cloned()
    }

    /// Notes who is in the town, if that has changed. **Inputs:** `conns`. **Output:** none.
    fn note_visitors(&self, conns: &HashMap<i64, Conn>) {
        let known = self.visitors.read().expect("visitors");
        if known.len() == conns.len() && conns.keys().all(|id| known.contains_key(id)) {
            return;
        }
        drop(known);
        let now = conns.iter().map(|(id, c)| (*id, c.who.clone())).collect();
        *self.visitors.write().expect("visitors") = now;
    }

    /// Whether an admin is in the town now. **Inputs:** `self`. **Output:** `true` if so.
    pub(crate) fn has_admins(&self) -> bool {
        self.admins.load(Ordering::Relaxed) > 0
    }

    /// Has the entities read again, after a change has been committed. **Inputs:** `self`.
    /// **Output:** none.
    pub(crate) fn entities_changed(&self) {
        self.entities.notify_one();
    }

    /// Sends an event to the loop. **Inputs:** `event`. **Output:** `false` if the loop is gone.
    pub(crate) async fn post(&self, event: Event) -> bool {
        self.events.send(event).await.is_ok()
    }
}

impl Default for WorldHandle {
    /// Same as [`WorldHandle::new`]. **Inputs:** none. **Output:** the handle.
    fn default() -> WorldHandle {
        WorldHandle::new()
    }
}

/// Starts the world loop of every realm that doesn't have one yet, and the UDP socket's.
///
/// **Inputs:** `st`. **Output:** none; the loops run as tokio tasks.
pub fn start_worlds(st: &AppState) {
    let mut first = false;
    for realm in st.realms_in_order() {
        if let Some(inbox) = realm.world.inbox.lock().expect("world inbox").take() {
            first = true;
            tokio::spawn(run_world(st.clone(), realm.clone(), inbox));
            tokio::spawn(watch_databases(st.clone(), realm.clone()));
            tokio::spawn(watch_entities(realm.clone()));
        }
    }
    if first {
        tokio::spawn(st.udp.clone().listen());
    }
}

/// Reads what stands in a realm's town, at the start, after every change and every
/// [`ENTITIES_EVERY`]. While the database is down, the town stays as it was.
///
/// **Inputs:** `realm`. **Output:** returns when the world loop is gone.
async fn watch_entities(realm: Arc<RealmHandle>) {
    let mut clock = interval(ENTITIES_EVERY);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = clock.tick() => {}
            _ = realm.world.entities.notified() => {}
        }
        match town_entities(&realm.primary().pool).await {
            Ok(all) => {
                let read = Event::Done {
                    replies: Vec::new(),
                    input: Some(Input::Entities(all)),
                };
                if !realm.world.post(read).await {
                    return;
                }
            }
            Err(e) => tracing::debug!(realm = %realm.realm.id, error = %e, "entities not read"),
        }
    }
}

/// Reads the state of a realm's databases again and again while an admin is in its town.
///
/// **Inputs:** `st`, `realm`. **Output:** returns when the world loop is gone.
async fn watch_databases(st: AppState, realm: Arc<RealmHandle>) {
    let mut clock = interval(WATCH_EVERY);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        clock.tick().await;
        if !realm.world.has_admins() {
            continue;
        }
        let primary = realm.primary().name;
        let state = ServerMsg::Cluster {
            realm: realm_group(&st, &realm).await,
        };
        // Read half before and half after a failover, it would make no sense; read it again.
        if realm.primary().name != primary {
            continue;
        }
        if !realm.world.post(Event::Admins(state)).await {
            return;
        }
    }
}

/// The loop of one realm's world.
///
/// **Inputs:** `st`, `realm`; `inbox` – events from the connections. **Output:** never returns.
async fn run_world(st: AppState, realm: Arc<RealmHandle>, mut inbox: mpsc::Receiver<Event>) {
    let (saver, positions) = mpsc::unbounded_channel();
    tokio::spawn(save_positions(realm.clone(), positions));
    let mut world = World::new(town(), &realm.realm.name);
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
        let admins = conns.values().filter(|c| c.role == Role::Admin).count();
        realm.world.admins.store(admins, Ordering::Relaxed);
        realm.world.note_visitors(&conns);
        for effect in world.tick(inputs) {
            match effect {
                Effect::Update { to, update } => {
                    let packet = update.encode();
                    let route = conns.get_mut(&to).map(|c| &mut c.route);
                    if route.is_some_and(|r| r.send(&st.udp, &packet, started)) {
                        send_to(&mut conns, to, Outgoing::packet(packet));
                    }
                }
                Effect::People { to, here, left } => {
                    tell(&mut conns, to, &ServerMsg::People { here, left });
                }
                Effect::Entities { to, entities } => {
                    tell(&mut conns, to, &ServerMsg::Entities { entities });
                }
                Effect::Save(positions) => {
                    let _ = saver.send(positions);
                }
                Effect::Train {
                    character_id,
                    skill_id,
                } => {
                    tokio::spawn(run_training(realm.clone(), character_id, skill_id));
                }
                Effect::Trade { from, to, amount } => {
                    tokio::spawn(run_trade(realm.clone(), from, to, amount));
                }
                Effect::Inspect { by, id } => {
                    // Only staff may know whose character it is.
                    let staff = conns.get(&by).is_some_and(|c| c.role >= Role::Moderator);
                    tokio::spawn(run_inspect(st.clone(), realm.clone(), staff, by, id));
                }
                Effect::Ask { from, to, bond } => match bond {
                    Bond::Friend => {
                        tokio::spawn(run_ask(st.clone(), realm.clone(), from, to));
                    }
                },
                Effect::Answer {
                    by,
                    to,
                    bond,
                    accept,
                } => match bond {
                    Bond::Friend => {
                        tokio::spawn(run_answer(st.clone(), realm.clone(), by, to, accept));
                    }
                },
                Effect::StoreChat(id, body) => {
                    tokio::spawn(run_chat(realm.clone(), id, body));
                }
                Effect::Chat(message) => tell(&mut conns, None, &ServerMsg::Chat { message }),
                Effect::Say {
                    to,
                    entity_id,
                    name,
                    text,
                } => {
                    let msg = ServerMsg::NpcSays {
                        entity_id,
                        name,
                        text,
                    };
                    tell(&mut conns, Some(to), &msg);
                }
                Effect::Refuse(id, text) => {
                    tell(&mut conns, Some(id), &ServerMsg::Notice { text });
                }
            }
        }
        slowest = slowest.max(started.elapsed());
        if world.ticks().is_multiple_of(60_000 / TICK_MS) {
            let (mut udp_bytes, mut tcp_bytes) = (0, 0);
            for c in conns.values_mut() {
                udp_bytes += std::mem::take(&mut c.route.sent);
                tcp_bytes += std::mem::take(&mut c.sent);
            }
            if !conns.is_empty() {
                tracing::info!(realm = %realm.realm.id, players = conns.len(), slowest_tick_us = slowest.as_micros(), udp_bytes, tcp_bytes, "world, last minute");
            }
            slowest = Duration::ZERO;
        }
    }
}

/// Queues a message for one player. A player who can't keep up loses the connection and enters
/// again, so nobody ever misses a message without noticing.
///
/// **Inputs:** `conns`, `id`, `msg`. **Output:** none.
fn send_to(conns: &mut HashMap<i64, Conn>, id: i64, msg: Outgoing) {
    if conns.get_mut(&id).is_some_and(|c| !c.queue(msg)) {
        conns.remove(&id);
    }
}

/// Sends a message to one player or to everybody.
///
/// **Inputs:** `conns`; `to` – the player, `None` for everybody; `msg`. **Output:** none.
fn tell(conns: &mut HashMap<i64, Conn>, to: Option<i64>, msg: &ServerMsg) {
    let msg = Outgoing::new(msg);
    match to {
        Some(id) => send_to(conns, id, msg),
        None => conns.retain(|_, c| c.queue(msg.clone())),
    }
}

/// Sends a message to the admins in the town, and to nobody else.
///
/// **Inputs:** `conns`, `msg`. **Output:** none.
fn tell_admins(conns: &mut HashMap<i64, Conn>, msg: &ServerMsg) {
    let msg = Outgoing::new(msg);
    conns.retain(|_, c| c.role != Role::Admin || c.queue(msg.clone()));
}

/// What a player is told when a job fails: rule violations as they are, database trouble in
/// general terms.
///
/// **Inputs:** `e`. **Output:** the text.
pub(crate) fn explain(e: &AppError) -> String {
    if e.status().is_client_error() {
        return e.to_string();
    }
    tracing::warn!(error = %e, "world job failed");
    "the database is unavailable right now".to_string()
}

/// Commits a training session on the realm primary and reports back to the loop.
///
/// **Inputs:** `realm`, `character_id`, `skill_id`. **Output:** none.
async fn run_training(realm: Arc<RealmHandle>, character_id: i64, skill_id: i16) {
    let mut save = Save::start(&realm, character_id, SaveKind::Training).await;
    let primary = realm.primary();
    let trained = train(&primary.pool, character_id, skill_id).await;
    save.end(&primary.name, trained.is_ok()).await;
    let (replies, result) = match trained {
        Ok((character, gained_xp)) => {
            let reply = ServerMsg::Trained {
                gained_xp,
                progress: Progress::of(&character, skill_id),
                source: primary.name,
            };
            (vec![(character_id, reply)], Ok(()))
        }
        Err(e) => (Vec::new(), Err(explain(&e))),
    };
    let done = Event::Done {
        replies,
        input: Some(Input::Trained(character_id, result)),
    };
    realm.world.post(done).await;
    save.follow().await;
}

/// Moves gold between two players (ordered locks and retries, Part 1 §4.3) and tells both.
///
/// **Inputs:** `realm`; `from`, `to` – characters in the world; `amount` – more than 0.
/// **Output:** none.
async fn run_trade(realm: Arc<RealmHandle>, from: i64, to: i64, amount: i64) {
    let mut save = Save::start(&realm, from, SaveKind::Trade).await;
    let primary = realm.primary();
    let trade = Trade {
        // The connection already proved that `from` belongs to the player.
        owner: None,
        from,
        to,
        amount,
    };
    let (result, _) = trade_with_retry(&primary.pool, trade, TradeMode::game()).await;
    save.end(&primary.name, result.is_ok()).await;
    let replies = match result {
        Ok(r) => [(from, r.from_gold), (to, r.to_gold)]
            .map(|(id, gold)| {
                let msg = ServerMsg::Traded {
                    from,
                    to,
                    amount,
                    gold,
                    attempts: r.attempts,
                    source: primary.name.clone(),
                };
                (id, msg)
            })
            .into(),
        Err(e) => vec![(from, ServerMsg::Notice { text: explain(&e) })],
    };
    let done = Event::Done {
        replies,
        input: None,
    };
    realm.world.post(done).await;
    save.follow().await;
}

/// Reads another player's public details, for staff also the account, and sends them.
///
/// **Inputs:** `st`, `realm`; `staff` – whether a staff member asks; `by` – who asks; `id` – whom
/// about. **Output:** none.
async fn run_inspect(st: AppState, realm: Arc<RealmHandle>, staff: bool, by: i64, id: i64) {
    let primary = realm.primary();
    let profiles = &st.profile_replica;
    let read = async {
        let character = public_character(&primary.pool, id).await?;
        let owner = if staff {
            Some(character_owner(&primary.pool, profiles, id).await?)
        } else {
            None
        };
        let friend = match (realm.world.visitor(by), realm.world.visitor(id)) {
            // Without the replica the popup still works; asking a friend again is refused later.
            (Some(a), Some(b)) => are_friends(profiles, a.account_id, b.account_id)
                .await
                .unwrap_or(false),
            _ => false,
        };
        Ok::<_, AppError>((character, owner, friend))
    };
    let msg = match read.await {
        Ok((character, owner, friend)) => ServerMsg::Inspected {
            character,
            source: primary.name,
            owner,
            friend,
        },
        Err(e) => ServerMsg::Notice { text: explain(&e) },
    };
    let done = Event::Done {
        replies: vec![(by, msg)],
        input: None,
    };
    realm.world.post(done).await;
}

/// Stores a chat message on the realm primary and reports back to the loop.
///
/// **Inputs:** `realm`; `character_id` – the speaker; `body`. **Output:** none.
async fn run_chat(realm: Arc<RealmHandle>, character_id: i64, body: String) {
    let mut save = Save::start(&realm, character_id, SaveKind::Chat).await;
    let primary = realm.primary();
    let stored = store_chat(&primary.pool, character_id, &body).await;
    save.end(&primary.name, stored.is_ok()).await;
    let done = Event::Done {
        replies: Vec::new(),
        input: Some(Input::ChatStored(
            character_id,
            stored.map_err(|e| explain(&e)),
        )),
    };
    realm.world.post(done).await;
    save.follow().await;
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
            mut conn,
            welcome,
        } => {
            let id = player.character_id;
            conn.queue(Outgoing::new(&welcome));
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
                ClientMsg::Interact => Some(Input::Interact(character_id)),
                ClientMsg::Chat { body } => Some(Input::Chat(character_id, body)),
                ClientMsg::Trade { to, amount } => Some(Input::Trade {
                    from: character_id,
                    to,
                    amount,
                }),
                ClientMsg::Inspect { character_id: id } => Some(Input::Inspect {
                    by: character_id,
                    id,
                }),
                ClientMsg::Ask { to, bond } => Some(Input::Ask {
                    from: character_id,
                    to,
                    bond,
                }),
                ClientMsg::Answer { to, bond, accept } => Some(Input::Answer {
                    by: character_id,
                    to,
                    bond,
                    accept,
                }),
                ClientMsg::Confirm { tick } => Some(Input::Confirmed(character_id, tick)),
                ClientMsg::Join { .. } => None,
            }
        }
        Event::Packet {
            character_id,
            conn,
            from,
            tick,
        } => {
            let c = conns.get_mut(&character_id).filter(|c| c.id == conn)?;
            c.route.heard(from, tick);
            Some(Input::Confirmed(character_id, tick))
        }
        Event::Done { replies, input } => {
            for (id, msg) in replies {
                tell(conns, Some(id), &msg);
            }
            input
        }
        Event::Admins(msg) => {
            tell_admins(conns, &msg);
            None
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
    ws.send(msg.msg).await.is_ok()
}

/// Somebody who may enter.
struct Guest {
    account_id: i64,
    token: String,
    role: Role,
    player: NewPlayer,
    /// The character as stored now, and the node it was read from.
    character: CharacterInfo,
    source: String,
}

/// Reads the join message and checks the token and the character.
///
/// **Inputs:** `st`, `realm`, `ws`. **Output:** who it is.
/// **Errors:** 400 no join message; 401/403 token or account; 403 someone else's character;
/// 404 unknown character; 503 database down.
async fn admit(st: &AppState, realm: &RealmHandle, ws: &mut WebSocket) -> Result<Guest, AppError> {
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
        sight: st.opts.sights.of(user.role),
    };
    let character = load_characters(&primary.pool, false, character_id)
        .await?
        .pop()
        .ok_or_else(|| AppError::NotFound("character".into()))?;
    Ok(Guest {
        account_id: user.account_id,
        token,
        role: user.role,
        player,
        character,
        source: primary.name,
    })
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
    let Guest {
        account_id,
        token,
        role,
        player,
        character,
        source,
    } = match admit(&st, &realm, &mut ws).await {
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
    // The key works until this function returns.
    let ticket = st.udp.admit(events, character_id, conn);
    let welcome = ServerMsg::Welcome {
        character_id,
        tick_ms: TICK_MS,
        character: Box::new(character),
        source,
        udp: ticket.offer(),
    };
    let who = Visitor {
        account_id,
        name: player.name.clone(),
    };
    let enter = Event::Enter {
        player,
        conn: Conn {
            id: conn,
            who,
            out,
            role,
            route: Route::default(),
            sent: 0,
        },
        welcome,
    };
    if events.send(enter).await.is_err() {
        return;
    }
    if let Some(msg) = play(
        &st,
        (&token, role),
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
/// **Inputs:** `st`; `token`, `role` – checked again every [`RECHECK`]; when the role has changed,
/// the connection is dropped and the client enters again with the new one; `character_id`, `conn` –
/// who this is; `events` – to the loop; `ws` – the player; `outbox` – from the loop.
/// **Output:** when the session ends, a last message to send, if any.
async fn play(
    st: &AppState,
    (token, role): (&str, Role),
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
                // A mute counts from the very next message, not from the next recheck.
                if matches!(msg, ClientMsg::Chat { .. }) {
                    let muted = match authenticate(st, token).await {
                        Ok(user) => (user.status == "muted").then(|| "you are muted".to_string()),
                        Err(e) => match refusal(&e) {
                            Some(msg) => return Some(msg),
                            None => Some(explain(&e)),
                        },
                    };
                    if let Some(text) = muted {
                        if !send(ws, Outgoing::new(&ServerMsg::Notice { text })).await {
                            return None;
                        }
                        continue;
                    }
                }
                events.send(Event::Message { character_id, conn, msg }).await.ok()?;
            }
            _ = recheck.tick() => {
                let checked: Result<AuthUser, AppError> = authenticate(st, token).await;
                match checked {
                    Ok(user) if user.role != role => return None,
                    Ok(_) => {}
                    Err(e) => if let Some(msg) = refusal(&e) {
                        return Some(msg);
                    },
                }
            }
        }
    }
}
