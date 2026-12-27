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
    /// Ask another player in the realm for something; a popup appears there.
    Ask { to: i64, bond: Bond },
    /// The answer to [`ServerMsg::Asked`]. `to` is the character who asked.
    Answer { to: i64, bond: Bond, accept: bool },
    /// The newest update that has arrived; the next ones hold what has changed since then.
    Confirm { tick: u64 },
}

/// What one player can ask another one for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bond {
    /// To be friends. This is between the two accounts.
    Friend,
    /// To join the guild of the one who asks. This is between characters.
    Guild,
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

/// What a training session has changed about a character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub skill_id: i16,
    /// Of this skill.
    pub level: i16,
    pub xp: i64,
    pub gold: i64,
    pub total_xp: i64,
    pub total_level: i64,
}

impl Progress {
    /// Takes the numbers from a character that has just trained.
    ///
    /// **Inputs:** `character` – after the commit; `skill_id`. **Output:** the progress.
    pub fn of(character: &CharacterInfo, skill_id: i16) -> Progress {
        let skill = character.skills.iter().find(|s| s.skill_id == skill_id);
        Progress {
            skill_id,
            level: skill.map_or(1, |s| s.level),
            xp: skill.map_or(0, |s| s.xp),
            gold: character.gold,
            total_xp: character.total_xp,
            total_level: character.total_level,
        }
    }

    /// Puts the numbers into a character. **Inputs:** `character`. **Output:** none.
    pub fn apply(&self, character: &mut CharacterInfo) {
        let skills = &mut character.skills;
        if let Some(s) = skills.iter_mut().find(|s| s.skill_id == self.skill_id) {
            (s.level, s.xp) = (self.level, self.xp);
        }
        character.gold = self.gold;
        character.total_xp = self.total_xp;
        character.total_level = self.total_level;
    }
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
        gained_xp: i64,
        #[serde(flatten)]
        progress: Progress,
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
        /// The two players are friends. Left out if they aren't.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        friend: bool,
    },
    /// Another player asks this one for something, and waits for [`ClientMsg::Answer`] for
    /// [`crate::game::ANSWER_WITHIN`].
    Asked {
        /// The character who asks.
        from: i64,
        name: String,
        bond: Bond,
        /// The guild to join.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guild: Option<String>,
    },
    /// News about this player's friends or guild. What the client knows about them may be old now.
    Social { bond: Bond, text: String },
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
    /// The realm is about to close; nothing that is done from now on will be kept.
    Closing {
        reason: String,
        /// Time that is left.
        seconds: u64,
    },
    /// The session has ended and the client must not reconnect by itself.
    Closed {
        reason: String,
        /// The realm itself is closed for a while, for everybody: back to the realm selection.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        realm_closed: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::SkillLevel;
    use crate::static_data::SKILLS;

    /// The result of a training session, put into the character from before, gives exactly the
    /// character from after; and it is much shorter than the whole character.
    #[test]
    fn progress_is_all_that_changes() {
        let skill = |id, name: &str, level, xp| SkillLevel {
            skill_id: id,
            name: name.into(),
            level,
            xp,
        };
        let mut before = CharacterInfo {
            character_id: 7,
            realm_id: "silverpine".into(),
            name: "Aria".into(),
            gold: 100,
            total_xp: 5000,
            total_level: 30,
            guild: None,
            skills: SKILLS.iter().map(|s| skill(s.id, s.name, 3, 500)).collect(),
        };
        let mut after = before.clone();
        (after.gold, after.total_xp, after.total_level) = (112, 5150, 31);
        (after.skills[4].level, after.skills[4].xp) = (4, 650);
        let progress = Progress::of(&after, after.skills[4].skill_id);
        let json = |v: &CharacterInfo| serde_json::to_string(v).unwrap();
        assert!(4 * serde_json::to_string(&progress).unwrap().len() < json(&after).len());
        progress.apply(&mut before);
        assert_eq!(json(&before), json(&after));
    }
}
