//! Measures what the game server sends to one player (SPEC Decision 12).
//!
//! It joins a realm like any other client, stands still and counts what arrives. A size is the
//! length of a message's JSON text; the few bytes that WebSocket, TCP and IP add aren't counted.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::{Duration, Instant};

use anyhow::bail;
use common::world_client::WorldConn;
use common::world_msg::{PlayerView, ServerMsg};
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
    /// Players in the town at the end.
    pub players: usize,
    /// Player entries in all `players` messages together…
    pub entries: usize,
    /// …and how many of them were new or different from the message before.
    pub changed: usize,
    /// Size the `players` messages would have with only those entries.
    pub changed_bytes: usize,
    /// The last `players` message, by character.
    last: HashMap<i64, PlayerView>,
}

/// Length of a message as it is sent. **Inputs:** `msg`. **Output:** bytes.
fn size(msg: &ServerMsg) -> usize {
    serde_json::to_string(msg)
        .expect("server messages are valid JSON")
        .len()
}

/// The name of a message's type. **Inputs:** `msg`. **Output:** e.g. `players`.
fn kind(msg: &ServerMsg) -> String {
    let json = serde_json::to_value(msg).expect("server messages are valid JSON");
    json["type"].as_str().unwrap_or("?").to_string()
}

/// A number of players in words. **Inputs:** `n`. **Output:** e.g. `31 players`.
fn people(n: usize) -> String {
    format!("{n} player{}", if n == 1 { "" } else { "s" })
}

impl Report {
    /// Counts one message. Everything before the first list of players belongs to entering.
    ///
    /// **Inputs:** `msg`. **Output:** none.
    pub fn add(&mut self, msg: &ServerMsg) {
        let ServerMsg::Players { tick, players } = msg else {
            if self.last.is_empty() {
                self.entering += size(msg);
            } else {
                self.count(msg);
            }
            return;
        };
        if self.last.is_empty() {
            self.entering += size(msg);
        } else {
            self.count(msg);
            let changed: Vec<PlayerView> = players
                .iter()
                .filter(|p| self.last.get(&p.character_id) != Some(p))
                .cloned()
                .collect();
            self.entries += players.len();
            self.changed += changed.len();
            self.changed_bytes += size(&ServerMsg::Players {
                tick: *tick,
                players: changed,
            });
        }
        self.players = players.len();
        self.last = players
            .iter()
            .map(|p| (p.character_id, p.clone()))
            .collect();
    }

    /// Adds a message to its kind. **Inputs:** `msg`. **Output:** none.
    fn count(&mut self, msg: &ServerMsg) {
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
        let rate = self.rate();
        writeln!(f, "{:<12}{:>36.0}\n", "total", rate)?;
        writeln!(f, "on entering, once: {:.1} kB", self.entering as f64 / 1e3)?;
        writeln!(
            f,
            "to all {}: about {:.0} kB/s",
            people(self.players),
            rate * self.players as f64 / 1e3
        )?;
        write!(
            f,
            "player entries that had changed: {:.0} %; sending only those: {:.1} kB/s to each",
            100.0 * self.changed as f64 / self.entries.max(1) as f64,
            self.per_second(self.changed_bytes) / 1e3
        )
    }
}

/// Joins a realm as a seeded player and counts what the server sends.
///
/// **Inputs:** `account_url`; `realm`; `email` – a player with a character there, who should not be
/// playing in another window; `time` – how long to watch. **Output:** the report.
/// **Errors:** a service can't be reached, the login is refused, there is no character on the
/// realm, or the server ends the session.
pub fn watch(
    account_url: &str,
    realm: &str,
    email: &str,
    time: Duration,
) -> anyhow::Result<Report> {
    let http = Client::builder().timeout(Duration::from_secs(20)).build()?;
    let account_url = account_url.trim_end_matches('/');
    let game = game_server(&http, account_url, realm)?;
    let (token, id) = log_in(&http, account_url, &game, realm, email)?;
    let conn = WorldConn::open(&game, realm, &token, id, || {});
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
        if let ServerMsg::Closed { reason } = &msg {
            bail!("the server ended the session: {reason}");
        }
        report.add(&msg);
        if entered.is_none() && matches!(msg, ServerMsg::Players { .. }) {
            entered = Some(Instant::now());
        }
    }
    report.time = entered.map_or(time, |at| at.elapsed());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use common::map::Dir;

    use super::*;

    /// A player in the town. **Inputs:** `id`, `x`. **Output:** the entry.
    fn at(id: i64, x: i32) -> PlayerView {
        PlayerView {
            character_id: id,
            name: format!("P{id}"),
            x,
            y: 5,
            dir: Dir::Down,
            training: None,
        }
    }

    /// A list of players. **Inputs:** `players`. **Output:** the message.
    fn list(players: Vec<PlayerView>) -> ServerMsg {
        ServerMsg::Players { tick: 7, players }
    }

    /// What arrives up to the first list of players is the price of entering; the rest is counted
    /// by type, with the exact size of its JSON.
    #[test]
    fn counts_bytes_by_type() {
        let entities = ServerMsg::Entities { entities: vec![] };
        let notice = ServerMsg::Notice { text: "hi".into() };
        let (first, second) = (list(vec![at(1, 5)]), list(vec![at(1, 6)]));
        let mut r = Report::default();
        for msg in [&entities, &first, &second, &notice, &notice] {
            r.add(msg);
        }
        assert_eq!(r.entering, size(&entities) + size(&first));
        let notices = Count {
            messages: 2,
            bytes: 2 * r#"{"type":"notice","text":"hi"}"#.len(),
        };
        assert_eq!(r.kinds["notice"], notices);
        assert_eq!(r.kinds["players"].messages, 1);
        assert_eq!(r.kinds.len(), 2);
        r.time = Duration::from_secs(2);
        assert_eq!(r.rate(), (size(&second) + notices.bytes) as f64 / 2.0);
    }

    /// Only entries that differ from the message before count as changed, and somebody new does.
    #[test]
    fn tells_changed_players_from_the_others() {
        let mut r = Report::default();
        r.add(&list(vec![at(1, 5), at(2, 5)]));
        assert_eq!((r.entries, r.changed), (0, 0), "nothing to compare with");
        r.add(&list(vec![at(1, 6), at(2, 5)]));
        assert_eq!((r.entries, r.changed), (2, 1));
        assert_eq!(r.changed_bytes, size(&list(vec![at(1, 6)])));
        r.add(&list(vec![at(1, 6), at(2, 5), at(3, 9)]));
        assert_eq!((r.entries, r.changed, r.players), (5, 2, 3));
    }

    /// The table adds up and has the rate for the whole town.
    #[test]
    fn prints_a_table() {
        let mut r = Report {
            time: Duration::from_secs(1),
            ..Report::default()
        };
        for x in 0..6 {
            r.add(&list(vec![at(1, x), at(2, 5)]));
        }
        let (each, text) = (size(&list(vec![at(1, 0), at(2, 5)])), r.to_string());
        assert!(text.starts_with("2 players in the town, 1 s"), "{text}");
        let row: Vec<&str> = text
            .lines()
            .find(|l| l.starts_with("players"))
            .unwrap()
            .split_whitespace()
            .collect();
        let (each, rate) = (each.to_string(), (5 * each).to_string());
        assert_eq!(row, ["players", "5.0", each.as_str(), rate.as_str()]);
        assert!(text.contains("had changed: 50 %"), "{text}");
    }
}
