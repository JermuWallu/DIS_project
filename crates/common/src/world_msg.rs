//! Messages of the 2D world, sent as JSON over one WebSocket per player
//! (`GET /realms/{realm}/world`, SPEC Decision 10).
//!
//! Clients send only *inputs*. Positions and every other result come from the server, which
//! collects inputs and answers once per tick.

use serde::{Deserialize, Serialize};

use crate::api::{CharacterInfo, ChatMessage, ClusterGroup, PublicCharacter};
use crate::map::Dir;

/// Length of one tick in milliseconds: a player walks at most one tile per tick.
pub const TICK_MS: u64 = 200;

/// Client → server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Must be the first message: who is playing. The token travels here and not in the URL, so it
    /// can't end up in a log.
    Join { token: String, character_id: i64 },
    /// The walking key now held down, or `None` when it was released.
    Walk { dir: Option<Dir> },
    /// The action key: starts or stops what can be done on this tile (training).
    Interact,
    /// Say something to everybody in the realm (1–200 characters).
    Chat { body: String },
    /// Send gold to another player in the realm.
    Trade { to: i64, amount: i64 },
    /// Look at another player in the realm.
    Inspect { character_id: i64 },
}

/// One player as everybody in the realm sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerView {
    pub character_id: i64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub dir: Dir,
    /// Skill being trained right now.
    pub training: Option<i16>,
}

/// Server → client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// The session has started.
    Welcome {
        character_id: i64,
        tick_ms: u64,
        /// The character as stored now.
        character: Box<CharacterInfo>,
        /// Database node the character was read from.
        source: String,
    },
    /// Everybody in the realm; sent after each tick in which something changed.
    Players { tick: u64, players: Vec<PlayerView> },
    /// A training session has been committed.
    Trained {
        skill_id: i16,
        gained_xp: i64,
        character: Box<CharacterInfo>,
        /// Database node that committed it.
        source: String,
    },
    /// A trade with this player has been committed; sent to both sides.
    Traded {
        from: i64,
        to: i64,
        amount: i64,
        /// The receiving player's own gold after this trade. When several trades finish at once,
        /// a later message can carry an older amount.
        gold: i64,
        /// Attempts it took (> 1 after a deadlock or lock timeout was retried).
        attempts: u32,
        /// Database node that committed it.
        source: String,
    },
    /// Answer to [`ClientMsg::Inspect`].
    Inspected {
        character: PublicCharacter,
        /// Database node it was read from.
        source: String,
    },
    /// Somebody said something; it is stored in the realm database.
    Chat { message: ChatMessage },
    /// State of the realm's database nodes, sent again and again. **Admins only** (Part 1
    /// Table 1: "see database cluster status").
    Cluster { realm: ClusterGroup },
    /// An input was refused or could not be saved.
    Notice { text: String },
    /// The session has ended and the client must not reconnect by itself.
    Closed { reason: String },
}
