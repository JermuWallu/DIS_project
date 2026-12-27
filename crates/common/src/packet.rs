//! The packets that tell a player where the others are (SPEC Decision 12).
//!
//! They are made to get lost. An [`Update`] holds absolute positions, never steps, and everything
//! that has changed since the last tick the client has confirmed. So the newest packet alone is
//! enough: older ones that arrive late are ignored, and nothing has to be sent again by itself.
//!
//! **Format:** a number is written in groups of 7 bits, lowest first; the top bit says that another
//! group follows, so small numbers take one byte. An update is the tick, the number of players, for
//! each player id, x, y and one byte for direction (2 bits) and skill (6 bits, 0 = not training),
//! then the number of those who are gone and their ids. About 5 bytes per player.

use std::collections::BTreeMap;

use crate::map::Dir;
use crate::world_msg::PlayerView;

/// Largest packet in bytes. It has to fit into one Ethernet frame together with the headers, also
/// through a VPN; a larger one would be split on the way, and one lost piece loses all of it.
pub const MAX_PACKET: usize = 1200;

/// What has changed around one player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    /// The server's tick; a larger one is newer.
    pub tick: u64,
    /// Players that are new, have moved or turned, or have started or stopped training.
    pub players: Vec<PlayerView>,
    /// Players that aren't there any more.
    pub gone: Vec<i64>,
}

/// Appends a number. **Inputs:** `out`, `n`. **Output:** none.
fn put(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Takes one byte off the front. **Inputs:** `bytes`. **Output:** the byte, `None` at the end.
fn take_byte(bytes: &mut &[u8]) -> Option<u8> {
    let (first, rest) = bytes.split_first()?;
    *bytes = rest;
    Some(*first)
}

/// Takes a number off the front.
///
/// **Inputs:** `bytes`. **Output:** the number, `None` if it is cut off or too large.
fn take(bytes: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = take_byte(bytes)?;
        let group = u64::from(byte & 0x7F);
        if group << shift >> shift != group {
            return None;
        }
        n |= group << shift;
        if byte < 0x80 {
            return Some(n);
        }
    }
    None
}

/// Takes a list off the front: how many, then each one.
///
/// **Inputs:** `bytes`; `one` – takes one element. **Output:** the list, `None` if it is cut off.
fn take_list<T>(bytes: &mut &[u8], one: impl Fn(&mut &[u8]) -> Option<T>) -> Option<Vec<T>> {
    let count = take(bytes)?;
    // Every element has at least one byte, so a false count can't ask for more memory than that.
    if count > bytes.len() as u64 {
        return None;
    }
    (0..count).map(|_| one(bytes)).collect()
}

/// Takes a player off the front. **Inputs:** `bytes`. **Output:** the player, `None` if damaged.
fn take_player(bytes: &mut &[u8]) -> Option<PlayerView> {
    let character_id = i64::try_from(take(bytes)?).ok()?;
    let x = i32::try_from(take(bytes)?).ok()?;
    let y = i32::try_from(take(bytes)?).ok()?;
    let pose = take_byte(bytes)?;
    Some(PlayerView {
        character_id,
        x,
        y,
        dir: Dir::ALL[usize::from(pose & 3)],
        training: Some(i16::from(pose >> 2)).filter(|skill| *skill != 0),
    })
}

impl Update {
    /// Packs the update. **Inputs:** `self`. **Output:** the bytes; can be over [`MAX_PACKET`].
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 6 * self.players.len() + 3 * self.gone.len());
        put(&mut out, self.tick);
        put(&mut out, self.players.len() as u64);
        for p in &self.players {
            put(&mut out, p.character_id as u64);
            put(&mut out, p.x as u64);
            put(&mut out, p.y as u64);
            let dir = Dir::ALL.iter().position(|d| *d == p.dir).unwrap_or(0) as u8;
            out.push(dir | (p.training.unwrap_or(0) as u8) << 2);
        }
        put(&mut out, self.gone.len() as u64);
        for id in &self.gone {
            put(&mut out, *id as u64);
        }
        out
    }

    /// Unpacks an update. **Inputs:** `bytes`. **Output:** the update, `None` if it is damaged.
    pub fn decode(mut bytes: &[u8]) -> Option<Update> {
        let bytes = &mut bytes;
        let update = Update {
            tick: take(bytes)?,
            players: take_list(bytes, take_player)?,
            gone: take_list(bytes, |b| i64::try_from(take(b)?).ok())?,
        };
        bytes.is_empty().then_some(update)
    }
}

/// What a client sends: which player it is, and the newest update that reached it over UDP. The key
/// takes 8 bytes, the tick follows as a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    /// From the welcome message; nobody else knows it.
    pub key: u64,
    /// 0 if none has come yet.
    pub tick: u64,
}

impl Hello {
    /// Packs it. **Inputs:** `self`. **Output:** the bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.key.to_le_bytes().to_vec();
        put(&mut out, self.tick);
        out
    }

    /// Unpacks it. **Inputs:** `bytes`. **Output:** the packet, `None` if it is damaged.
    pub fn decode(bytes: &[u8]) -> Option<Hello> {
        let (key, mut rest) = bytes.split_first_chunk()?;
        let tick = take(&mut rest)?;
        let key = u64::from_le_bytes(*key);
        rest.is_empty().then_some(Hello { key, tick })
    }
}

/// Where everybody is, put together from the updates that arrived.
#[derive(Debug, Clone, Default)]
pub struct Picture {
    /// Tick of the newest update; this is what the client confirms.
    pub tick: u64,
    pub players: BTreeMap<i64, PlayerView>,
}

impl Picture {
    /// Takes over an update, unless a newer one was there first.
    ///
    /// **Inputs:** `update`. **Output:** `true` if it was news.
    pub fn apply(&mut self, update: &Update) -> bool {
        if update.tick <= self.tick {
            return false;
        }
        self.tick = update.tick;
        for id in &update.gone {
            self.players.remove(id);
        }
        for p in &update.players {
            self.players.insert(p.character_id, p.clone());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::static_data::SKILLS;

    /// A player. **Inputs:** `id`, `x`, `y`. **Output:** the entry.
    fn at(id: i64, x: i32, y: i32) -> PlayerView {
        PlayerView {
            character_id: id,
            x,
            y,
            dir: Dir::Left,
            training: None,
        }
    }

    /// A full town of ordinary size. **Inputs:** `n` – players. **Output:** the update.
    fn crowd(n: i64) -> Update {
        Update {
            tick: 432_000,
            players: (0..n).map(|i| at(1000 + 37 * i, 39, 27)).collect(),
            gone: vec![],
        }
    }

    /// Whatever goes in comes out: every direction and skill, small and very large numbers.
    #[test]
    fn packs_and_unpacks() {
        let mut players = vec![at(i64::MAX, i32::MAX, 0), at(0, 127, 128)];
        for dir in Dir::ALL {
            for training in SKILLS.iter().map(|s| Some(s.id)).chain([None]) {
                let id = players.len() as i64;
                players.push(PlayerView {
                    dir,
                    training,
                    ..at(id, 3, 4)
                });
            }
        }
        for update in [
            Update::default(),
            Update {
                tick: u64::MAX,
                players,
                gone: vec![5, i64::MAX, 0],
            },
        ] {
            assert_eq!(Update::decode(&update.encode()), Some(update));
        }
    }

    /// A packet that is cut off, too long or full of nonsense is refused and never panics.
    #[test]
    fn refuses_damaged_packets() {
        let good = Update {
            gone: vec![9],
            ..crowd(3)
        }
        .encode();
        for n in 0..good.len() {
            assert_eq!(Update::decode(&good[..n]), None, "cut after {n} bytes");
        }
        assert_eq!(Update::decode(&[&good[..], &[0]].concat()), None);
        // A number with too many groups, and a list that claims to be huge.
        assert_eq!(Update::decode(&[0xFF; 11]), None);
        assert_eq!(Update::decode(&[1, 0xFF, 0xFF, 0xFF, 0x7F]), None);
        let mut noise = 1u64;
        for len in 0..5000usize {
            let bytes: Vec<u8> = (0..len % 60)
                .map(|_| {
                    noise = noise.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(11);
                    (noise >> 56) as u8
                })
                .collect();
            let _ = Update::decode(&bytes);
        }
    }

    /// The client's packet: 9 bytes at first, and nothing but a whole one is accepted.
    #[test]
    fn hello_packs_and_unpacks() {
        for tick in [0, 5, 432_000, u64::MAX] {
            let hello = Hello {
                key: 0xFEDC_BA98_7654_3210,
                tick,
            };
            let bytes = hello.encode();
            assert_eq!(Hello::decode(&bytes), Some(hello));
            assert_eq!(Hello::decode(&bytes[..bytes.len() - 1]), None);
            assert_eq!(Hello::decode(&[&bytes[..], &[1]].concat()), None);
        }
        assert_eq!(Hello::decode(b""), None);
    }

    /// 31 players take less than 200 bytes, and more than 200 fit into one packet.
    #[test]
    fn packets_are_small() {
        assert!(crowd(31).encode().len() < 200);
        assert!(crowd(200).encode().len() <= MAX_PACKET);
    }

    /// Late and doubled updates change nothing.
    #[test]
    fn only_newer_updates_count() {
        let update = |tick, x, gone| Update {
            tick,
            players: vec![at(1, x, 5)],
            gone,
        };
        let mut p = Picture::default();
        assert!(p.apply(&update(3, 7, vec![])));
        assert!(!p.apply(&update(3, 8, vec![])), "the same again");
        assert!(!p.apply(&update(2, 6, vec![])), "an older one");
        assert_eq!((p.tick, p.players[&1].x), (3, 7));
        let left = Update {
            tick: 4,
            players: vec![at(2, 1, 1)],
            gone: vec![1, 77],
        };
        assert!(p.apply(&left));
        assert_eq!(p.players.keys().collect::<Vec<_>>(), [&2]);
    }
}
