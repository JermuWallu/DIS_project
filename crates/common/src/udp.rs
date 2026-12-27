//! The player's end of the UDP line on which positions arrive (SPEC Decision 12).
//!
//! It answers every packet with a [`Hello`], which names the newest update that came this way, and
//! says hello once a second when nothing comes, so that the server knows where to send and routers
//! keep the way open. To show that lost packets do no harm, it can throw some away on purpose.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::packet::{Hello, MAX_PACKET, Update};

/// Longest silence of the client.
const SAY_HELLO: Duration = Duration::from_secs(1);

/// Where the server listens for UDP packets; part of the welcome message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpOffer {
    pub port: u16,
    /// Names this session in every packet.
    pub key: u64,
}

/// How the updates have arrived so far.
#[derive(Debug, Default)]
pub struct Counts {
    /// Packets received over UDP.
    pub received: AtomicU64,
    /// Packets that came over UDP and were thrown away on purpose.
    pub lost: AtomicU64,
    /// Updates that came over the WebSocket.
    pub over_tcp: AtomicU64,
}

impl Counts {
    /// Reads the counts. **Inputs:** `self`. **Output:** received, lost, over TCP.
    pub fn read(&self) -> (u64, u64, u64) {
        let read = |n: &AtomicU64| n.load(Ordering::Relaxed);
        (read(&self.received), read(&self.lost), read(&self.over_tcp))
    }
}

/// Throws packets away at random.
struct Loss {
    percent: u64,
    state: u64,
}

impl Loss {
    /// Decides about one packet. **Inputs:** `self`. **Output:** `true` if it is lost.
    fn hits(&mut self) -> bool {
        self.state = self
            .state
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(11);
        (self.state >> 33) % 100 < self.percent
    }
}

/// An open UDP line to a game server.
pub struct Line {
    socket: UdpSocket,
    key: u64,
    /// The newest update that came over this line.
    tick: u64,
    /// When this end last sent something.
    spoke: Instant,
    loss: Loss,
}

impl Line {
    /// Opens the line and says hello.
    ///
    /// **Inputs:** `server` – its address, the same as for the WebSocket; `offer` – from the welcome
    /// message; `loss` – percentage of packets to throw away, in both directions.
    /// **Output:** the line. **Errors:** no socket can be opened.
    pub fn open(server: IpAddr, offer: UdpOffer, loss: u8) -> std::io::Result<Line> {
        let any: IpAddr = match server {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0))?;
        // Packets from anywhere else are dropped by the system.
        socket.connect(SocketAddr::new(server, offer.port))?;
        socket.set_nonblocking(true)?;
        let mut line = Line {
            socket,
            key: offer.key,
            tick: 0,
            spoke: Instant::now(),
            loss: Loss {
                percent: loss.into(),
                state: offer.key,
            },
        };
        line.say_hello();
        Ok(line)
    }

    /// Tells the server the newest update. It may get lost. **Inputs:** `self`. **Output:** none.
    fn say_hello(&mut self) {
        self.spoke = Instant::now();
        let hello = Hello {
            key: self.key,
            tick: self.tick,
        };
        if !self.loss.hits() {
            let _ = self.socket.send(&hello.encode());
        }
    }

    /// Takes all updates that have arrived and confirms them; never waits.
    ///
    /// **Inputs:** `counts` – extended. **Output:** the updates, in order of arrival.
    pub fn receive(&mut self, counts: &Counts) -> Vec<Update> {
        let mut updates = Vec::new();
        let mut buf = [0u8; MAX_PACKET + 1];
        // Errors also mean "nothing there": the system reports here when the port is closed.
        while let Ok(n) = self.socket.recv(&mut buf) {
            if self.loss.hits() {
                counts.lost.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let Some(update) = Update::decode(&buf[..n]) {
                counts.received.fetch_add(1, Ordering::Relaxed);
                self.tick = self.tick.max(update.tick);
                updates.push(update);
            }
        }
        if !updates.is_empty() || self.spoke.elapsed() > SAY_HELLO {
            self.say_hello();
        }
        updates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server's socket and a line to it. **Inputs:** `loss`. **Output:** both.
    fn line(loss: u8) -> (UdpSocket, Line) {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let at = server.local_addr().unwrap();
        let offer = UdpOffer {
            port: at.port(),
            key: 77,
        };
        (server, Line::open(at.ip(), offer, loss).unwrap())
    }

    /// The next hello that reaches the server. **Inputs:** `server`. **Output:** it, and from where.
    fn hello(server: &UdpSocket) -> Option<(Hello, SocketAddr)> {
        let mut buf = [0; 64];
        let (n, from) = server.recv_from(&mut buf).ok()?;
        Some((Hello::decode(&buf[..n]).unwrap(), from))
    }

    /// The line announces itself, confirms the newest update even if an older one comes later, and
    /// ignores rubbish.
    #[test]
    fn confirms_what_arrives() {
        let (server, mut line) = line(0);
        let (first, client) = hello(&server).unwrap();
        assert_eq!(first, Hello { key: 77, tick: 0 });
        let update = |tick| Update {
            tick,
            ..Update::default()
        };
        server.send_to(&update(9).encode(), client).unwrap();
        server.send_to(&update(8).encode(), client).unwrap();
        server.send_to(b"\xFF\xFFrubbish", client).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let counts = Counts::default();
        assert_eq!(line.receive(&counts), [update(9), update(8)]);
        assert_eq!(counts.read(), (2, 0, 0));
        assert_eq!(hello(&server).unwrap().0, Hello { key: 77, tick: 9 });
        assert!(line.receive(&counts).is_empty());
        assert!(hello(&server).is_none(), "nothing new, nothing said");
        line.spoke -= SAY_HELLO;
        line.receive(&counts);
        assert_eq!(hello(&server).unwrap().0.tick, 9, "after a second");
    }

    /// The losses on purpose are about as many as asked for.
    #[test]
    fn loses_the_share_asked_for() {
        for percent in [0, 30, 100] {
            let mut loss = Loss { percent, state: 5 };
            let hits = (0..10_000).filter(|_| loss.hits()).count() as u64;
            assert!(hits.abs_diff(100 * percent) < 200, "{hits} of 10,000");
        }
    }
}
