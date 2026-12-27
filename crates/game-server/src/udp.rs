//! The server's end of the UDP lines on which positions travel (SPEC Decision 12).
//!
//! One socket serves all players. A packet is accepted only with the random key that its player got
//! in the welcome message over the WebSocket; it says where that player is and which update has
//! arrived, and nothing else. Without a valid key there is no answer at all.
//!
//! **If UDP doesn't get through,** in either direction, the updates also go over the WebSocket. They
//! are still sent over UDP as well, so it is noticed at once when that works again.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use common::packet::{Hello, MAX_PACKET};
use common::udp::UdpOffer;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::socket::Event;

/// How long updates may stay unconfirmed over UDP before the WebSocket helps out.
const PATIENCE: Duration = Duration::from_secs(2);

/// A player's session, as the UDP socket knows it.
struct Session {
    events: mpsc::Sender<Event>,
    character_id: i64,
    conn: u64,
}

/// The UDP socket of a game server.
pub struct UdpPort {
    socket: UdpSocket,
    /// The port clients have to use.
    port: u16,
    sessions: Mutex<HashMap<u64, Session>>,
}

/// The right to use the UDP socket; ends when it is dropped.
pub(crate) struct Ticket {
    udp: Arc<UdpPort>,
    key: u64,
}

impl UdpPort {
    /// Opens the socket. Must be called inside the tokio runtime.
    ///
    /// **Inputs:** `listen` – address and port; `public_port` – the port to tell the clients, if it
    /// is another one. **Output:** the socket. **Errors:** the port is taken.
    pub fn bind(listen: &str, public_port: Option<u16>) -> anyhow::Result<UdpPort> {
        let socket = std::net::UdpSocket::bind(listen)
            .and_then(|s| s.set_nonblocking(true).map(|()| s))
            .and_then(UdpSocket::from_std)
            .with_context(|| format!("bind UDP {listen}"))?;
        let port = match public_port {
            Some(port) => port,
            None => socket.local_addr()?.port(),
        };
        Ok(UdpPort {
            socket,
            port,
            sessions: Mutex::default(),
        })
    }

    /// The address the socket listens on. **Inputs:** `self`. **Output:** the address.
    pub fn local_addr(&self) -> SocketAddr {
        self.socket.local_addr().expect("a bound socket")
    }

    /// Gives a player a key of their own.
    ///
    /// **Inputs:** `self`; `events` – to the realm's loop; `character_id`, `conn` – who it is.
    /// **Output:** the ticket; keep it as long as the player is here.
    pub(crate) fn admit(
        self: &Arc<UdpPort>,
        events: &mpsc::Sender<Event>,
        character_id: i64,
        conn: u64,
    ) -> Ticket {
        let key = rand::random();
        let session = Session {
            events: events.clone(),
            character_id,
            conn,
        };
        self.sessions.lock().expect("sessions").insert(key, session);
        Ticket {
            udp: self.clone(),
            key,
        }
    }

    /// Passes the clients' packets to the loops of their realms.
    ///
    /// **Inputs:** `self`. **Output:** never returns.
    pub(crate) async fn listen(self: Arc<UdpPort>) {
        let mut buf = [0u8; 64];
        loop {
            let Ok((n, from)) = self.socket.recv_from(&mut buf).await else {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            };
            let Some(hello) = Hello::decode(&buf[..n]) else {
                continue;
            };
            if let Some(s) = self.sessions.lock().expect("sessions").get(&hello.key) {
                // If the loop is busy, this packet is lost like any other.
                let _ = s.events.try_send(Event::Packet {
                    character_id: s.character_id,
                    conn: s.conn,
                    from,
                    tick: hello.tick,
                });
            }
        }
    }
}

impl Ticket {
    /// What the player has to know. **Inputs:** `self`. **Output:** the port and the key.
    pub fn offer(&self) -> UdpOffer {
        UdpOffer {
            port: self.udp.port,
            key: self.key,
        }
    }
}

impl Drop for Ticket {
    /// Makes the key worthless. **Inputs:** `self`. **Output:** none.
    fn drop(&mut self) {
        self.udp
            .sessions
            .lock()
            .expect("sessions")
            .remove(&self.key);
    }
}

/// The way to one player.
#[derive(Debug, Default)]
pub(crate) struct Route {
    /// Where the player's last packet came from.
    addr: Option<SocketAddr>,
    /// The newest update that arrived there over UDP.
    tick: u64,
    /// Since when UDP hasn't confirmed what was sent.
    waiting: Option<Instant>,
    /// Bytes sent since the last report in the log, without the headers of UDP and IP.
    pub sent: usize,
}

impl Route {
    /// Takes note of a packet from the player.
    ///
    /// **Inputs:** `from`; `tick` – the newest update that arrived over UDP. **Output:** none.
    pub fn heard(&mut self, from: SocketAddr, tick: u64) {
        self.addr = Some(from);
        if tick > self.tick {
            (self.tick, self.waiting) = (tick, None);
        }
    }

    /// Sends an update over UDP, if possible. It may get lost.
    ///
    /// **Inputs:** `udp`; `packet`; `now`.
    /// **Output:** `true` if it has to go over the WebSocket as well.
    pub fn send(&mut self, udp: &UdpPort, packet: &[u8], now: Instant) -> bool {
        let Some(addr) = self.addr.filter(|_| packet.len() <= MAX_PACKET) else {
            return true;
        };
        if let Ok(n) = udp.socket.try_send_to(packet, addr) {
            self.sent += n;
        }
        now.duration_since(*self.waiting.get_or_insert(now)) > PATIENCE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Before the player's first packet, for packets that are too big, and while UDP confirms
    /// nothing, the WebSocket is needed too; and no longer once a confirmation comes over UDP.
    #[tokio::test]
    async fn the_websocket_helps_out() {
        let udp = UdpPort::bind("127.0.0.1:0", None).unwrap();
        let player = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        player.set_nonblocking(true).unwrap();
        let from = player.local_addr().unwrap();
        udp.socket.writable().await.unwrap();
        let (mut route, start) = (Route::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        assert!(route.send(&udp, b"abc", at(0)), "address unknown");
        route.heard(from, 0);
        assert!(!route.send(&udp, b"abc", at(100)));
        assert!(route.send(&udp, &[0; MAX_PACKET + 1], at(100)), "too big");
        assert!(!route.send(&udp, b"def", at(2000)));
        assert!(route.send(&udp, b"ghi", at(2200)), "never confirmed");
        route.heard(from, 0);
        assert!(route.send(&udp, b"jkl", at(2300)), "only a hello");
        route.heard(from, 7);
        assert!(!route.send(&udp, b"mno", at(9000)), "works again");
        std::thread::sleep(Duration::from_millis(50));
        let mut buf = [0; 10];
        let mut got = Vec::new();
        while let Ok(n) = player.recv(&mut buf) {
            got.push(String::from_utf8(buf[..n].to_vec()).unwrap());
        }
        assert_eq!(got, ["abc", "def", "ghi", "jkl", "mno"], "UDP all the time");
        assert_eq!(route.sent, 15);
    }

    /// Only the key opens the way to a player's loop, and only as long as the ticket is kept.
    #[tokio::test]
    async fn a_key_belongs_to_one_session() {
        let udp = Arc::new(UdpPort::bind("127.0.0.1:0", None).unwrap());
        tokio::spawn(udp.clone().listen());
        let (events, mut inbox) = mpsc::channel(8);
        let ticket = udp.admit(&events, 42, 5);
        let key = ticket.offer().key;
        assert_eq!(ticket.offer().port, udp.local_addr().port());
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let say = async |bytes: &[u8]| client.send_to(bytes, udp.local_addr()).await.unwrap();
        say(b"rubbish").await;
        say(&Hello {
            key: key ^ 1,
            tick: 9,
        }
        .encode())
        .await;
        say(&Hello { key, tick: 3 }.encode()).await;
        let Some(Event::Packet {
            character_id,
            conn,
            from,
            tick,
        }) = inbox.recv().await
        else {
            panic!("no packet")
        };
        assert_eq!((character_id, conn, tick), (42, 5, 3), "only the third");
        assert_eq!(from, client.local_addr().unwrap());
        drop(ticket);
        say(&Hello { key, tick: 4 }.encode()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(inbox.try_recv().is_err(), "the session is over");
        assert!(client.try_recv(&mut [0; 9]).is_err(), "never an answer");
    }
}
