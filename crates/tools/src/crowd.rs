//! A crowd of players that walk, train and trade by themselves (SPEC Decision 10).
//!
//! They are ordinary clients: they log in at the account service with seeded accounts, ask it for
//! the game server, and play over the same WebSocket as everybody else. They never touch a
//! database. That makes them a load test, and company for the demo: write "give me money" in the
//! chat and all of them trade with you at once. They accept every friend request and invitation.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use common::api::{CharacterInfo, LoginRequest, LoginResponse, RegionInfo, Sourced};
use common::map::{Dir, Map, town};
use common::static_data::SKILLS;
use common::topology::Topology;
use common::world_client::WorldConn;
use common::world_msg::{ClientMsg, PlayerView, ServerMsg};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use reqwest::blocking::Client;

use crate::mockgen::{FIXED_ACCOUNTS, Sizes, generate};

/// What the crowd reacts to in the chat, in any case and anywhere in the message.
pub const MAGIC_WORDS: &str = "give me money";

/// The same person can't ask again before this.
const ASK_AGAIN: Duration = Duration::from_secs(5);

/// Pause before trying to get back into a realm that has closed for a while.
const COME_BACK: Duration = Duration::from_secs(2);

/// A destination is given up after this, e.g. after a reconnect.
const GIVE_UP: Duration = Duration::from_secs(40);

/// What some of them say when they pay.
const REPLIES: [&str; 6] = [
    "here you go!",
    "fine, take it",
    "spend it wisely",
    "I want that back",
    "for the realm!",
    "don't tell the others",
];

/// Settings of a crowd.
#[derive(Debug, Clone)]
pub struct Crowd {
    pub account_url: String,
    pub realm: String,
    /// Number of players.
    pub count: usize,
    /// Train at the training tiles (otherwise they only walk around and trade).
    pub train: bool,
    /// Seed the mock data was made with; tells which accounts exist.
    pub seed: u64,
}

/// Steps from every tile to a destination, for walking there around obstacles.
pub struct Route {
    steps: Vec<u32>,
    width: i32,
}

impl Route {
    /// Measures the way to a tile from everywhere (breadth-first search).
    ///
    /// **Inputs:** `map`; `to` – a walkable tile. **Output:** the route.
    pub fn new(map: &Map, to: (i32, i32)) -> Route {
        let mut route = Route {
            steps: vec![u32::MAX; (map.width * map.height) as usize],
            width: map.width,
        };
        route.steps[(to.1 * map.width + to.0) as usize] = 0;
        let mut queue = VecDeque::from([to]);
        while let Some(at) = queue.pop_front() {
            for dir in Dir::ALL {
                let next = (at.0 + dir.delta().0, at.1 + dir.delta().1);
                if map.walkable(next.0, next.1) && route.left(next) == u32::MAX {
                    route.steps[(next.1 * map.width + next.0) as usize] = route.left(at) + 1;
                    queue.push_back(next);
                }
            }
        }
        route
    }

    /// Steps left from a walkable tile. **Inputs:** `at`. **Output:** the count.
    pub fn left(&self, at: (i32, i32)) -> u32 {
        self.steps[(at.1 * self.width + at.0) as usize]
    }

    /// The direction to walk from a tile.
    ///
    /// **Inputs:** `map`, `at`. **Output:** the direction, or `None` at the destination.
    pub fn next(&self, map: &Map, at: (i32, i32)) -> Option<Dir> {
        Dir::ALL.into_iter().find(|d| {
            let next = (at.0 + d.delta().0, at.1 + d.delta().1);
            map.walkable(next.0, next.1) && self.left(next) < self.left(at)
        })
    }
}

/// Whether a chat message asks the crowd for money. **Inputs:** `body`. **Output:** `true` if so.
pub fn asks_for_money(body: &str) -> bool {
    body.to_lowercase().contains(MAGIC_WORDS)
}

/// The accounts a crowd plays: ordinary seeded players with a character on the realm.
///
/// **Inputs:** `topo`; `realm`; `count`; `seed` – of the mock data. **Output:** their emails.
/// **Errors:** unknown realm, or not enough such accounts.
pub fn cast(topo: &Topology, realm: &str, count: usize, seed: u64) -> anyhow::Result<Vec<String>> {
    let world = generate(topo, Sizes::default(), seed);
    let data = world
        .realms
        .get(realm)
        .with_context(|| format!("unknown realm {realm}"))?;
    let emails: Vec<String> = world
        .accounts
        .iter()
        // The named demo accounts are for people.
        .skip(FIXED_ACCOUNTS.len())
        .filter(|a| a.role == "player" && a.status == "active")
        .filter(|a| data.characters.iter().any(|c| c.account_id == a.id))
        .take(count)
        .map(|a| a.email.clone())
        .collect();
    if emails.len() < count {
        bail!("only {} accounts can play on {realm}", emails.len());
    }
    Ok(emails)
}

/// Logs in and finds the player's first character on the realm.
///
/// **Inputs:** `http`; `account_url`; `game` – game server URL; `realm`; `email`.
/// **Output:** the session token and the character id.
/// **Errors:** login refused, no character, or a service that can't be reached.
pub(crate) fn log_in(
    http: &Client,
    account_url: &str,
    game: &str,
    realm: &str,
    email: &str,
) -> anyhow::Result<(String, i64)> {
    let login = LoginRequest {
        email: email.to_string(),
        password: crate::DEMO_PASSWORD.to_string(),
    };
    let session: LoginResponse = http
        .post(format!("{account_url}/login"))
        .json(&login)
        .send()?
        .error_for_status()?
        .json()?;
    let characters: Sourced<Vec<CharacterInfo>> = http
        .get(format!("{game}/realms/{realm}/characters"))
        .bearer_auth(&session.token)
        .send()?
        .error_for_status()?
        .json()?;
    let first = characters
        .data
        .first()
        .with_context(|| format!("{email} has no character on {realm}"))?;
    Ok((session.token, first.character_id))
}

/// Asks the account service which game server runs a realm.
///
/// **Inputs:** `http`; `account_url`; `realm`. **Output:** the game server's URL.
/// **Errors:** the account service can't be reached, or it doesn't know the realm.
pub(crate) fn game_server(http: &Client, account_url: &str, realm: &str) -> anyhow::Result<String> {
    let regions: Vec<RegionInfo> = http
        .get(format!("{account_url}/regions"))
        .send()
        .context("reach the account service")?
        .error_for_status()?
        .json()?;
    let region = regions
        .iter()
        .find(|r| r.realms.iter().any(|x| x.id == realm))
        .with_context(|| format!("no region has the realm {realm}"))?;
    Ok(region.game_url(account_url))
}

/// Runs a crowd until it is told to stop.
///
/// **Inputs:** `crowd`; `stop` – set to end it. **Output:** how many players took part.
/// **Errors:** the account service can't be reached, or it doesn't know the realm. Single players
/// who can't log in are reported and left out.
pub fn run(crowd: &Crowd, stop: &AtomicBool) -> anyhow::Result<usize> {
    let topo = Topology::load_default()?;
    let emails = cast(&topo, &crowd.realm, crowd.count, crowd.seed)?;
    let http = Client::builder().timeout(Duration::from_secs(20)).build()?;
    let account_url = crowd.account_url.trim_end_matches('/');
    let game = game_server(&http, account_url, &crowd.realm)?;
    tracing::info!(count = emails.len(), realm = %crowd.realm, %game, "the crowd is on its way");
    let playing = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for (i, email) in emails.iter().enumerate() {
            let (http, game, playing) = (&http, &game, &playing);
            scope.spawn(move || {
                // A password check is slow on purpose, so don't arrive all at once.
                std::thread::sleep(Duration::from_millis(60 * i as u64));
                match log_in(http, account_url, game, &crowd.realm, email) {
                    Ok((token, id)) => {
                        playing.fetch_add(1, Ordering::Relaxed);
                        loop {
                            let conn = WorldConn::open(game, &crowd.realm, &token, id, || {});
                            let walker = Walker::new(id, crowd.train, crowd.seed + i as u64);
                            if !walker.live(&conn, stop) {
                                break;
                            }
                            std::thread::sleep(COME_BACK);
                        }
                    }
                    Err(e) => tracing::warn!(%email, error = %format!("{e:#}"), "stays home"),
                }
            });
        }
    });
    Ok(playing.into_inner())
}

/// What a player of the crowd is doing.
enum Plan {
    /// Standing around until then.
    Rest(Instant),
    /// Walking somewhere, to train there if it is a training tile; gives up at the time given.
    Go(Route, Instant),
    /// Training until then.
    Train(Instant),
}

/// One player of the crowd.
struct Walker {
    id: i64,
    /// The player as the server last described them.
    me: Option<PlayerView>,
    /// The town, with what stands in it.
    map: Map,
    train: bool,
    rng: StdRng,
    plan: Plan,
    /// The walking key the server knows to be down.
    held: Option<Dir>,
    /// The action key was pressed; wait to see its effect before pressing again.
    pressed: Option<Instant>,
    /// Trade to make: whom, how much, and when.
    owes: Option<(i64, i64, Instant)>,
    /// Who asked last, and when.
    asked: Option<(i64, Instant)>,
}

impl Walker {
    /// Creates a player. **Inputs:** `id` – character; `train`; `seed`. **Output:** the player.
    fn new(id: i64, train: bool, seed: u64) -> Walker {
        Walker {
            id,
            me: None,
            map: town().clone(),
            train,
            rng: StdRng::seed_from_u64(seed),
            plan: Plan::Rest(Instant::now()),
            held: None,
            pressed: None,
            owes: None,
            asked: None,
        }
    }

    /// Plays until told to stop or until the server ends the session.
    ///
    /// **Inputs:** `conn`, `stop`. **Output:** `true` if only the realm has closed for a while, so it
    /// is worth coming back.
    fn live(mut self, conn: &WorldConn, stop: &AtomicBool) -> bool {
        let send = |msg| conn.send(msg);
        while !stop.load(Ordering::Relaxed) {
            match conn.recv(Duration::from_millis(50)) {
                Some(msg) => {
                    if let ServerMsg::Closed { realm_closed, .. } = &msg
                        && *realm_closed
                    {
                        return true;
                    }
                    if !self.hear(msg, &send) {
                        return false;
                    }
                }
                // While nobody moves, no news comes.
                None => self.go_on(&send),
            }
            self.pay(&send);
        }
        false
    }

    /// Continues with the plan without news from the server.
    ///
    /// **Inputs:** `send`. **Output:** none; nothing happens before the player is in the town.
    fn go_on(&mut self, send: &dyn Fn(ClientMsg)) {
        if let Some(me) = self.me.clone() {
            self.act(send, &me);
        }
    }

    /// Reacts to a message from the server.
    ///
    /// **Inputs:** `msg`; `send` – sends an input to the server.
    /// **Output:** `false` when the server has ended the session.
    fn hear(&mut self, msg: ServerMsg, send: &dyn Fn(ClientMsg)) -> bool {
        match msg {
            ServerMsg::Players(update) => {
                let me = update.players.into_iter();
                if let Some(me) = me.rev().find(|p| p.character_id == self.id) {
                    self.me = Some(me);
                }
                self.go_on(send);
            }
            ServerMsg::Chat { message } if message.character_id != self.id => {
                if asks_for_money(&message.body) {
                    self.promise(message.character_id);
                }
            }
            ServerMsg::Entities { entities } => {
                self.map.set_obstacles(entities.iter().map(|e| (e.x, e.y)));
                // The way may be blocked now; choose a new one.
                self.plan = Plan::Rest(Instant::now());
            }
            // Friendly people: they say yes to everybody.
            ServerMsg::Asked { from, bond, .. } => send(ClientMsg::Answer {
                to: from,
                bond,
                accept: true,
            }),
            // A new connection starts with no key held.
            ServerMsg::Welcome { .. } => (self.me, self.held, self.pressed) = (None, None, None),
            ServerMsg::Closed { reason, .. } => {
                tracing::warn!(character = self.id, %reason, "had to leave");
                return false;
            }
            _ => {}
        }
        true
    }

    /// Decides to give somebody money in a moment.
    ///
    /// **Inputs:** `who`. **Output:** none; nothing happens if they have only just asked.
    fn promise(&mut self, who: i64) {
        let now = Instant::now();
        if self
            .asked
            .is_some_and(|(id, at)| id == who && now.duration_since(at) < ASK_AGAIN)
        {
            return;
        }
        self.asked = Some((who, now));
        let reaction = Duration::from_millis(self.rng.random_range(0..300));
        self.owes = Some((who, self.rng.random_range(10..=100), now + reaction));
    }

    /// Makes the promised trade when it is time. **Inputs:** `send`. **Output:** none.
    fn pay(&mut self, send: &dyn Fn(ClientMsg)) {
        let Some((to, amount, _)) = self.owes.take_if(|(_, _, at)| *at <= Instant::now()) else {
            return;
        };
        send(ClientMsg::Trade { to, amount });
        if self.rng.random_bool(0.2) {
            let line = REPLIES.choose(&mut self.rng).expect("there are replies");
            send(ClientMsg::Chat {
                body: (*line).into(),
            });
        }
    }

    /// Continues with the plan.
    ///
    /// **Inputs:** `send`; `me` – as the server sees this player. **Output:** none.
    fn act(&mut self, send: &dyn Fn(ClientMsg), me: &PlayerView) {
        let (now, map, at) = (Instant::now(), &self.map, (me.x, me.y));
        let want = match &self.plan {
            Plan::Go(route, _) => route.next(map, at),
            _ => None,
        };
        if want != self.held {
            send(ClientMsg::Walk { dir: want });
            self.held = want;
        }
        match &self.plan {
            Plan::Rest(until) if *until <= now => self.plan = self.new_plan(now),
            Plan::Go(_, give_up) if *give_up <= now => self.plan = Plan::Rest(now),
            Plan::Go(route, _) if route.left(at) == 0 => {
                let on_plate = self.train && map.skill_at(me.x, me.y).is_some();
                self.plan = if on_plate {
                    Plan::Train(now + Duration::from_secs(self.rng.random_range(12..30)))
                } else {
                    Plan::Rest(now + Duration::from_millis(self.rng.random_range(500..4000)))
                };
            }
            Plan::Train(until) if *until <= now => self.plan = Plan::Rest(now),
            Plan::Train(_) if me.training.is_none() => {
                let waiting = self
                    .pressed
                    .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1));
                if map.skill_at(me.x, me.y).is_none() {
                    // Carried one tile too far by the last key: walk back later.
                    self.plan = Plan::Rest(now);
                } else if !waiting {
                    send(ClientMsg::Interact);
                    self.pressed = Some(now);
                }
            }
            _ => {}
        }
    }

    /// Picks the next destination: often a training tile, otherwise anywhere near the square.
    ///
    /// **Inputs:** `now`. **Output:** the plan.
    fn new_plan(&mut self, now: Instant) -> Plan {
        let map = &self.map;
        let to = if self.train && self.rng.random_bool(0.6) {
            let skill = SKILLS.choose(&mut self.rng).expect("there are skills");
            map.training_tile(skill.id).expect("every skill has a tile")
        } else {
            loop {
                let to = (self.rng.random_range(8..32), self.rng.random_range(8..22));
                if map.walkable(to.0, to.1) && map.skill_at(to.0, to.1).is_none() {
                    break to;
                }
            }
        };
        Plan::Go(Route::new(map, to), now + GIVE_UP)
    }
}

#[cfg(test)]
mod tests {
    use common::packet::Update;
    use common::world_msg::EntityView;

    use super::*;

    /// Following a route from the spawn reaches every training tile in the promised steps.
    #[test]
    fn routes_lead_to_the_destination() {
        let map = town();
        for s in SKILLS {
            let to = map.training_tile(s.id).unwrap();
            let route = Route::new(map, to);
            let (mut at, mut steps) = (map.spawn, 0);
            while let Some(d) = route.next(map, at) {
                at = (at.0 + d.delta().0, at.1 + d.delta().1);
                assert!(map.walkable(at.0, at.1));
                steps += 1;
            }
            assert_eq!((at, steps), (to, route.left(map.spawn)), "{}", s.name);
        }
    }

    /// News of player 7. **Inputs:** `x`, `y` – where they stand. **Output:** the message.
    fn standing_at(x: i32, y: i32) -> ServerMsg {
        ServerMsg::Players(Update {
            tick: 1,
            players: vec![PlayerView {
                character_id: 7,
                x,
                y,
                dir: Dir::Down,
                training: None,
            }],
            gone: vec![],
        })
    }

    /// Players of the crowd go around entities: with something on three sides they leave by the
    /// fourth, wherever they are going.
    #[test]
    fn the_crowd_walks_around_entities() {
        let (x, y) = town().spawn;
        let entities: Vec<EntityView> = [(x - 1, y), (x + 1, y), (x, y - 1)]
            .iter()
            .zip(1..)
            .map(|((x, y), entity_id)| EntityView {
                entity_id,
                template_id: 1,
                name: "Forest Wolf".into(),
                x: *x,
                y: *y,
                level: 5,
            })
            .collect();
        let here = || standing_at(x, y);
        let mut walks = 0;
        for seed in 0..20 {
            let mut walker = Walker::new(7, true, seed);
            let sent = std::cell::RefCell::new(Vec::new());
            let send = |msg| sent.borrow_mut().push(msg);
            let entities = entities.clone();
            assert!(walker.hear(ServerMsg::Entities { entities }, &send));
            // The first update makes a plan, the second starts to walk.
            for _ in 0..2 {
                walker.hear(here(), &send);
            }
            for msg in sent.into_inner() {
                let down = ClientMsg::Walk {
                    dir: Some(Dir::Down),
                };
                assert_eq!(msg, down, "seed {seed}");
                walks += 1;
            }
        }
        assert!(walks > 15, "{walks}");
    }

    /// The server sends nothing while nothing changes, so a player whose rest is over has to walk on
    /// without news. Otherwise a crowd that happens to rest all at once never moves again.
    #[test]
    fn the_crowd_goes_on_when_the_server_is_silent() {
        let (x, y) = town().spawn;
        let mut walker = Walker::new(7, false, 1);
        let sent = std::cell::RefCell::new(Vec::new());
        let send = |msg| sent.borrow_mut().push(msg);
        walker.go_on(&send);
        assert!(sent.borrow().is_empty(), "not in the town yet");
        walker.hear(standing_at(x, y), &send);
        for _ in 0..3 {
            walker.go_on(&send);
        }
        let sent = sent.into_inner();
        assert!(
            matches!(sent[..], [ClientMsg::Walk { dir: Some(_) }]),
            "{sent:?}"
        );
    }

    /// The crowd listens for one phrase, in any case.
    #[test]
    fn magic_words() {
        assert!(asks_for_money("give me money"));
        assert!(asks_for_money("Please GIVE ME MONEY!!"));
        assert!(!asks_for_money("money"));
    }

    /// The crowd is made of ordinary active players, and asking for too many is an error.
    #[test]
    fn cast_uses_ordinary_players() {
        let topo = Topology::load_default().unwrap();
        let emails = cast(&topo, "silverpine", 30, crate::DEFAULT_SEED).unwrap();
        assert_eq!(emails.len(), 30);
        for (_, fixed, _, _) in FIXED_ACCOUNTS {
            assert!(!emails.iter().any(|e| e == fixed));
        }
        assert!(cast(&topo, "atlantis", 1, 42).is_err());
        assert!(cast(&topo, "silverpine", 1_000_000, 42).is_err());
    }

    /// Someone who asks twice in a row is paid once.
    #[test]
    fn asking_twice_pays_once() {
        let mut w = Walker::new(1, false, 1);
        w.promise(7);
        let first = w.owes.take();
        assert!(matches!(first, Some((7, 10..=100, _))));
        w.promise(7);
        assert!(w.owes.is_none());
        w.promise(8);
        assert!(w.owes.is_some(), "somebody else may ask");
    }
}
