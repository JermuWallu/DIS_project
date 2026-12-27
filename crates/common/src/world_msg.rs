//! Messages of the 2D world, sent as JSON over one WebSocket per player
//! (`GET /realms/{realm}/world`, SPEC Decision 10).
//!
//! Clients send only *inputs*. Every result comes from the server, which collects inputs and
//! answers once per tick. Where everybody is travels apart from these messages, in small packets
//! (see [`crate::packet`]), over UDP if it gets through.

use serde::{Deserialize, Serialize};

use crate::api::{CharacterInfo, CharacterOwner, ChatMessage, ClusterGroup, PublicCharacter};
use crate::map::Dir;
use crate::packet::Update;
use crate::udp::UdpOffer;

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
    /// The action key: stops training, or talks to the NPC in front, or starts training on this
    /// tile.
    Interact,
    /// Say something to everybody in the realm (1–200 characters).
    Chat { body: String },
    /// Send gold to another player in the realm.
    Trade { to: i64, amount: i64 },
    /// Look at another player in the realm.
    Inspect { character_id: i64 },
    /// The newest update that has arrived; the next ones hold what has changed since then.
    Confirm { tick: u64 },
}

/// The name of a player in the realm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    #[serde(rename = "id")]
    pub character_id: i64,
    pub name: String,
}

/// One player as the others see it.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerView {
    pub character_id: i64,
    pub x: i32,
    pub y: i32,
    pub dir: Dir,
    /// Skill being trained right now.
    pub training: Option<i16>,
}

/// Something that stands in the town: a person, a monster or a thing. Nobody can walk through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityView {
    pub entity_id: i64,
    /// What it is and looks like (see `static_data::ENTITY_TEMPLATES`).
    pub template_id: i32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub level: i32,
}

/// What a save is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveKind {
    Training,
    Trade,
    Chat,
}

/// How far a save has got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SaveState {
    /// The transaction has been sent to the primary.
    Started,
    /// It is committed and on the disks of these nodes: the primary first, then the synchronous
    /// standby, if there is one.
    Committed { nodes: Vec<String>, ms: u64 },
    /// It was refused, or the database could not be reached; nothing is known to be saved.
    Failed,
    /// The asynchronous replica has it now too. Comes after `Committed`, or never.
    Replicated { node: String },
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
        /// The way for the packets with positions.
        udp: UdpOffer,
    },
    /// Who has come and who has left; on entering, everybody who is here.
    People {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        here: Vec<Person>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<i64>,
    },
    /// Where people are. Never sent as text: it travels as a packet, and the connection puts it
    /// between the other messages.
    #[serde(skip)]
    Players(Update),
    /// Everything that stands in the town; sent on entering and whenever an admin has changed it.
    Entities { entities: Vec<EntityView> },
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
        /// Whose character it is. **Moderators and admins only.**
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<CharacterOwner>,
    },
    /// Somebody said something; it is stored in the realm database.
    Chat { message: ChatMessage },
    /// An NPC answers this player. Nobody else gets it, and it isn't stored.
    NpcSays {
        entity_id: i64,
        name: String,
        text: String,
    },
    /// State of the realm's database nodes, sent again and again. **Admins only** (Part 1
    /// Table 1: "see database cluster status").
    Cluster { realm: ClusterGroup },
    /// Progress of one save of a player in the realm. **Admins only.**
    Save {
        /// Tells saves apart.
        id: u64,
        /// Whose action it was; in a trade, the one who pays.
        character_id: i64,
        kind: SaveKind,
        #[serde(flatten)]
        state: SaveState,
    },
    /// An input was refused or could not be saved.
    Notice { text: String },
    /// The session has ended and the client must not reconnect by itself.
    Closed { reason: String },
}
