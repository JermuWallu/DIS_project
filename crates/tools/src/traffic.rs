//! Measures what the game server sends to one player (SPEC Decision 12).
//!
//! It joins a realm like any other client, stands still and counts what arrives. The bytes that
//! WebSocket, TCP and IP add aren't counted.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use anyhow::bail;
use common::world_client::WorldConn;
use common::world_msg::ServerMsg;
use reqwest::blocking::Client;

use crate::crowd::{game_server, log_in};

/// Time the server gets to let the player in.
const ENTER_TIMEOUT: Duration = Duration::from_secs(10);

/// Messages of one kind.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Count {
    pub messages: usize,
    pub bytes: usize,
}

/// What one player has received.
#[derive(Debug, Default)]
pub struct Report {
    /// Bytes sent once, when the player entered.
    pub entering: usize,
    /// Everything after that, by message type.
    pub kinds: BTreeMap<String, Count>,
    /// Time over which `kinds` was counted.
    pub time: Duration,
    /// Players in the realm at the end.
    pub players: usize,
    /// Updates that came over UDP, were thrown away on purpose, and came over the WebSocket.
    pub ways: (u64, u64, u64),
    /// The first update has come.
    entered: bool,
}

/// Length of a message as it is sent. **Inputs:** `msg`. **Output:** bytes.
fn size(msg: &ServerMsg) -> usize {
    match msg {
        ServerMsg::Players(update) => update.encode().len(),
        msg => serde_json::to_string(msg)
            .expect("server messages are valid JSON")
            .len(),
    }
}

/// The name of a message's type. **Inputs:** `msg`. **Output:** e.g. `positions`.
fn kind(msg: &ServerMsg) -> String {
    if let ServerMsg::Players(_) = msg {
        return "positions".into();
    }
    let json = serde_json::to_value(msg).expect("server messages are valid JSON");
    json["type"].as_str().unwrap_or("?").to_string()
}

/// A number of players in words. **Inputs:** `n`. **Output:** e.g. `31 players`.
fn people(n: usize) -> String {
    format!("{n} player{}", if n == 1 { "" } else { "s" })
}

impl Report {
    /// Counts one message. Everything up to the first update belongs to entering.
    ///
    /// **Inputs:** `msg`. **Output:** none.
    pub fn add(&mut self, msg: &ServerMsg) {
        if let ServerMsg::People { here, left } = msg {
            self.players = (self.players + here.len()).saturating_sub(left.len());
        }
        if !self.entered {
            self.entering += size(msg);
            self.entered = matches!(msg, ServerMsg::Players(_));
            return;
        }
        let count = self.kinds.entry(kind(msg)).or_default();
        count.messages += 1;
        count.bytes += size(msg);
    }

    /// Bytes per second to this player. **Inputs:** `self`. **Output:** the rate.
    pub fn rate(&self) -> f64 {
        let bytes: usize = self.kinds.values().map(|c| c.bytes).sum();
        self.per_second(bytes)
    }

    /// Divides by the time measured. **Inputs:** `n`. **Output:** `n` per second.
    fn per_second(&self, n: usize) -> f64 {
        n as f64 / self.time.as_secs_f64().max(0.001)
    }
}

impl fmt::Display for Report {
    /// Writes the report as a table, largest share first.
    ///
    /// **Inputs:** `f`. **Output:** the text. **Errors:** from the formatter.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut kinds: Vec<_> = self.kinds.iter().collect();
        kinds.sort_by_key(|(_, c)| std::cmp::Reverse(c.bytes));
        writeln!(
            f,
            "{} in the town, {:.0} s, received by one of them:\n",
            people(self.players),
            self.time.as_secs_f64()
        )?;
        writeln!(
            f,
            "{:<12}{:>10}{:>14}{:>12}",
            "message", "per s", "bytes each", "bytes/s"
        )?;
        for (name, c) in kinds {
            writeln!(
                f,
                "{:<12}{:>10.1}{:>14}{:>12.0}",
                name,
                self.per_second(c.messages),
                c.bytes / c.messages,
                self.per_second(c.bytes)
            )?;
        }
        writeln!(f, "{:<12}{:>36.0}\n", "total", self.rate())?;
        writeln!(f, "on entering, once: {:.1} kB", self.entering as f64 / 1e3)?;
        let (udp, lost, tcp) = self.ways;
        write!(f, "positions: {udp} packets over UDP, {tcp} over TCP")?;
        if lost > 0 {
            write!(f, "; {lost} more thrown away on purpose")?;
        }
        Ok(())
    }
}

/// Joins a realm as a seeded player and counts what the server sends.
///
/// **Inputs:** `account_url`; `realm`; `email` – a player with a character there, who should not be
/// playing in another window; `loss` – percentage of UDP packets to throw away; `time` – how long to
/// watch. **Output:** the report.
/// **Errors:** a service can't be reached, the login is refused, there is no character on the
/// realm, or the server ends the session.
pub fn watch(
    account_url: &str,
    realm: &str,
    email: &str,
    loss: u8,
    time: Duration,
) -> anyhow::Result<Report> {
    let http = Client::builder().timeout(Duration::from_secs(20)).build()?;
    let account_url = account_url.trim_end_matches('/');
    let game = game_server(&http, account_url, realm)?;
    let (token, id) = log_in(&http, account_url, &game, realm, email)?;
    let conn = WorldConn::open_lossy(&game, realm, &token, id, loss, || {});
    let mut report = Report::default();
    let asked = Instant::now();
    let mut entered: Option<Instant> = None;
    loop {
        match entered {
            Some(at) if at.elapsed() >= time => break,
            None if asked.elapsed() > ENTER_TIMEOUT => bail!("the server didn't let {email} in"),
            _ => {}
        }
        let Some(msg) = conn.recv(Duration::from_millis(20)) else {
            continue;
        };
        if let ServerMsg::Closed { reason, .. } = &msg {
            bail!("the server ended the session: {reason}");
        }
        report.add(&msg);
        if entered.is_none() && matches!(msg, ServerMsg::Players(_)) {
            entered = Some(Instant::now());
        }
    }
    report.time = entered.map_or(time, |at| at.elapsed());
    report.ways = conn.counts.read();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use common::map::Dir;
    use common::packet::Update;
    use common::world_msg::{Person, PlayerView};

    use super::*;

    /// An update about one player. **Inputs:** `x` – where they are. **Output:** the message.
    fn step(x: i32) -> ServerMsg {
        ServerMsg::Players(Update {
            tick: 7,
            players: vec![PlayerView {
                character_id: 1,
                x,
                y: 5,
                dir: Dir::Down,
                training: None,
            }],
            gone: vec![],
        })
    }

    /// Somebody comes and others leave. **Inputs:** `id`, `left`. **Output:** the message.
    fn people(id: i64, left: Vec<i64>) -> ServerMsg {
        let here = vec![Person {
            character_id: id,
            name: format!("P{id}"),
        }];
        ServerMsg::People { here, left }
    }

    /// What arrives up to the first update is the price of entering; the rest is counted by type,
    /// with the exact size it has on the wire.
    #[test]
    fn counts_bytes_by_type() {
        let notice = ServerMsg::Notice { text: "hi".into() };
        let names = people(1, vec![]);
        let mut r = Report::default();
        for msg in [&names, &step(5), &step(6), &step(7), &notice] {
            r.add(msg);
        }
        assert_eq!(r.entering, size(&names) + size(&step(5)));
        assert_eq!(r.players, 1);
        // Tick, count, id, x, y, direction, count of those gone.
        let steps = Count {
            messages: 2,
            bytes: 2 * 7,
        };
        assert_eq!(r.kinds["positions"], steps);
        let text = r#"{"type":"notice","text":"hi"}"#.len();
        assert_eq!(r.kinds["notice"].bytes, text);
        r.time = Duration::from_secs(2);
        assert_eq!(r.rate(), (14 + text) as f64 / 2.0);
    }

    /// The table adds up and knows how many people are in the town.
    #[test]
    fn prints_a_table() {
        let mut r = Report {
            time: Duration::from_secs(1),
            ..Report::default()
        };
        for id in 1..=3 {
            r.add(&people(id, vec![]));
        }
        for x in 0..6 {
            r.add(&step(x));
        }
        r.add(&people(4, vec![1, 2]));
        let text = r.to_string();
        assert!(text.starts_with("2 players in the town, 1 s"), "{text}");
        let row: Vec<&str> = text
            .lines()
            .find(|l| l.starts_with("positions"))
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(row, ["positions", "5.0", "7", "35"]);
    }
}
