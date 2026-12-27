//! Integration tests for Task 35: positions over UDP with real sockets (SPEC Decision 12).
//! Run: `cargo test -p game-server --test udp -- --ignored` (needs the stack + seed).

mod support;

use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::auth::Role;
use common::map::{Dir, town};
use common::packet::Hello;
use common::world_msg::ClientMsg;
use game_server::Options;
use support::{Harness, Player, start, start_with};

/// Something between the clients and the server that decides which packets get through.
struct Relay {
    port: u16,
    server: Arc<OnceLock<SocketAddr>>,
}

impl Relay {
    /// Starts a relay on a free port.
    ///
    /// **Inputs:** `passes` – called for each packet with `true` if it comes from a client; tells
    /// whether it gets through. **Output:** the relay; the server's address is set later.
    fn new(mut passes: impl FnMut(bool) -> bool + Send + 'static) -> Relay {
        let front = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = front.local_addr().unwrap().port();
        let server: Arc<OnceLock<SocketAddr>> = Arc::default();
        let target = server.clone();
        std::thread::spawn(move || {
            let tick = Some(Duration::from_millis(1));
            front.set_read_timeout(tick).unwrap();
            // One socket towards the server for each client, so that it can tell them apart.
            let mut clients: Vec<(SocketAddr, UdpSocket)> = Vec::new();
            let mut buf = [0u8; 2000];
            loop {
                if let Ok((n, from)) = front.recv_from(&mut buf) {
                    let known = clients.iter().position(|(c, _)| *c == from);
                    let i = known.unwrap_or_else(|| {
                        let back = UdpSocket::bind("127.0.0.1:0").unwrap();
                        back.set_nonblocking(true).unwrap();
                        clients.push((from, back));
                        clients.len() - 1
                    });
                    if let Some(server) = target.get()
                        && passes(true)
                    {
                        let _ = clients[i].1.send_to(&buf[..n], server);
                    }
                }
                for (client, back) in &clients {
                    while let Ok((n, _)) = back.recv_from(&mut buf) {
                        if passes(false) {
                            let _ = front.send_to(&buf[..n], client);
                        }
                    }
                }
            }
        });
        Relay { port, server }
    }

    /// Starts a game server whose clients go through this relay. **Output:** the server.
    async fn serve(&self) -> Harness {
        let opts = Options {
            background_jobs: false,
            udp_public_port: Some(self.port),
            ..support::test_options()
        };
        let h = start_with("eu", opts).await;
        self.server.set(h.state.udp.local_addr()).unwrap();
        h
    }
}

/// Two new players at the spawn of Ironhollow. **Inputs:** `h`. **Output:** both, with their ids.
async fn two(h: &Harness) -> [(Player, i64); 2] {
    let mut both = Vec::new();
    for _ in 0..2 {
        let (_, token) = h.account(Role::Player).await;
        let id = h.character("ironhollow", &token).await;
        both.push((h.enter("ironhollow", &token, id), id));
    }
    both.try_into().ok().unwrap()
}

/// Walks one player a few tiles to the left and checks that the other one sees it.
///
/// **Inputs:** `a`, `b` – players with their ids. **Output:** how long the first step took.
fn walk_and_watch((a, id): &(Player, i64), (b, _): &(Player, i64)) -> Duration {
    let from = b.wait_player(*id, |_| true).x;
    let dir = if from > town().spawn.0 - 3 {
        Dir::Left
    } else {
        Dir::Right
    };
    let start = Instant::now();
    a.send(ClientMsg::Walk { dir: Some(dir) });
    b.wait_player(*id, |p| p.x != from);
    let first = start.elapsed();
    b.wait_player(*id, |p| (p.x - from).abs() >= 3);
    a.send(ClientMsg::Walk { dir: None });
    first
}

/// After entering, positions come over UDP; the WebSocket is only needed until the server knows
/// where the player is.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn positions_come_over_udp() {
    let h = start("eu").await;
    let [a, b] = two(&h).await;
    a.0.wait_player(b.1, |_| true);
    b.0.drain_players(Duration::from_millis(500));
    let before = b.0.ways();
    assert!(before.2 <= 3, "{before:?}");
    walk_and_watch(&a, &b);
    let after = b.0.ways();
    assert!(after.0 >= before.0 + 3, "{before:?} {after:?}");
    assert_eq!(after.2, before.2, "nothing over TCP");
}

/// Packets with a wrong key, or none at all, get no answer, and the town doesn't notice them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn strangers_get_no_answer() {
    let h = start("eu").await;
    let [a, b] = two(&h).await;
    b.0.wait_player(a.1, |_| true);
    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    let quick = Some(Duration::from_millis(20));
    stranger.set_read_timeout(quick).unwrap();
    for key in 0..500u64 {
        let hello = Hello { key, tick: 1 };
        stranger
            .send_to(&hello.encode(), h.state.udp.local_addr())
            .unwrap();
        let rubbish = key.to_le_bytes();
        stranger
            .send_to(&rubbish[..key as usize % 8], h.state.udp.local_addr())
            .unwrap();
    }
    walk_and_watch(&a, &b);
    assert!(stranger.recv(&mut [0; 2000]).is_err(), "no answer");
}

/// Where UDP is blocked completely, the town works over the WebSocket from the start. Where only the
/// way to the player is blocked, it takes over after about 2 seconds and then stays.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn blocked_udp_falls_back_to_the_websocket() {
    let nothing = Relay::new(|_| false);
    let h = nothing.serve().await;
    let [a, b] = two(&h).await;
    let first = walk_and_watch(&a, &b);
    assert!(first < Duration::from_secs(1), "{first:?}");
    assert_eq!(b.0.ways().0, 0, "nothing over UDP");

    let one_way = Relay::new(|from_client| from_client);
    let h = one_way.serve().await;
    let [a, b] = two(&h).await;
    b.0.wait_player(a.1, |_| true);
    b.0.drain_players(Duration::from_millis(500));
    let first = walk_and_watch(&a, &b);
    assert!(first < Duration::from_secs(3), "{first:?}");
    let next = walk_and_watch(&a, &b);
    assert!(next < Duration::from_secs(1), "remembered: {next:?}");
    assert_eq!(b.0.ways().0, 0, "nothing over UDP");
}

/// With 30 % of all packets lost in both directions, everybody ends up where the server has them,
/// and a trade is exact.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_bad_line_does_no_harm() {
    let mut noise = 1u64;
    let relay = Relay::new(move |_| {
        noise = noise.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(11);
        (noise >> 33) % 10 >= 3
    });
    let h = relay.serve().await;
    let [a, b] = two(&h).await;
    b.0.wait_player(a.1, |_| true);
    a.0.wait_player(b.1, |_| true);
    for dir in [Dir::Left, Dir::Down, Dir::Right, Dir::Up, Dir::Left] {
        a.0.send(ClientMsg::Walk { dir: Some(dir) });
        a.0.drain_players(Duration::from_millis(700));
        a.0.send(ClientMsg::Walk { dir: None });
        b.0.drain_players(Duration::from_millis(300));
    }
    // Long enough for a few repetitions.
    a.0.drain_players(Duration::from_secs(2));
    b.0.drain_players(Duration::from_millis(300));
    let (own, seen) = (a.0.seen(a.1).unwrap(), b.0.seen(a.1).unwrap());
    assert_eq!(own, seen, "both see the same");
    assert!(a.0.ways().0 > 10, "{:?}", a.0.ways());

    // The server saves the position when a player leaves: that is the truth.
    let db = h.realm_db("ironhollow").await;
    sqlx::query("UPDATE character SET gold = 100 WHERE character_id = ANY($1)")
        .bind([a.1, b.1])
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(a.0.trade(b.1, 40), Ok(60));
    let gold: i64 = sqlx::query_scalar("SELECT gold FROM character WHERE character_id = $1")
        .bind(b.1)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(gold, 140, "exactly once");
    drop(a.0);
    let mut stored = (None, None);
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        stored = sqlx::query_as("SELECT pos_x, pos_y FROM character WHERE character_id = $1")
            .bind(a.1)
            .fetch_one(&db)
            .await
            .unwrap();
        if stored == (Some(own.x), Some(own.y)) {
            break;
        }
    }
    assert_eq!(stored, (Some(own.x), Some(own.y)));
}
