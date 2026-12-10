//! Deterministic mock-data generator for the `seed` tool (Moodle: "a good amount of mock-up data").
//!
//! Everything here is pure: the same seed and topology always give the same data, so the
//! generator is unit-tested without a database. `seed` only writes what this produces.

use std::collections::{HashMap, HashSet};

use common::game::{level_for_xp, xp_for_level};
use common::static_data::{ENTITY_TEMPLATES, SKILLS, ZONES};
use common::topology::Topology;
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};

/// One account (both vertical fragments: profile + login).
#[derive(Debug, Clone)]
pub struct Account {
    pub id: i64,
    pub nickname: String,
    pub email: String,
    pub role: &'static str,
    pub status: &'static str,
}

/// One character with its 10 skills; `skills[i]` is `(skill_id, level, xp)`.
#[derive(Debug, Clone)]
pub struct Character {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    pub gold: i64,
    pub skills: Vec<(i16, i16, i64)>,
}

impl Character {
    /// Sum of the character's skill XP (the redundant `total_xp` column, Part 1 §3.2).
    ///
    /// **Inputs:** `self`. **Output:** total XP.
    pub fn total_xp(&self) -> i64 {
        self.skills.iter().map(|s| s.2).sum()
    }
}

/// A guild with its members as `(character_id, rank)`.
#[derive(Debug, Clone)]
pub struct Guild {
    pub id: i64,
    pub name: String,
    pub members: Vec<(i64, &'static str)>,
}

/// A world entity: `(template_id, zone, level, spawned_by)`.
pub type Entity = (i32, &'static str, i32, Option<i64>);

/// An activity log row: `(character_id, account_id, kind, detail, seconds_ago)`.
pub type Activity = (i64, i64, &'static str, String, i32);

/// A chat message: `(character_id, account_id, body, seconds_ago)`.
pub type Chat = (i64, i64, String, i32);

/// All rows for one realm database (its horizontal fragment).
#[derive(Debug, Clone, Default)]
pub struct RealmData {
    pub characters: Vec<Character>,
    pub guilds: Vec<Guild>,
    pub entities: Vec<Entity>,
    pub activity: Vec<Activity>,
    pub chat: Vec<Chat>,
}

/// The complete generated world.
#[derive(Debug, Clone)]
pub struct World {
    pub accounts: Vec<Account>,
    /// Friendship pairs, stored in both directions.
    pub friendships: Vec<(i64, i64)>,
    /// Per realm id.
    pub realms: HashMap<String, RealmData>,
    /// `(account_id, region_id, total_xp)` as the leaderboard push would compute it.
    pub leaderboard: Vec<(i64, String, i64)>,
}

/// Sizes of the generated world.
#[derive(Debug, Clone, Copy)]
pub struct Sizes {
    pub accounts: usize,
    pub guilds_per_realm: usize,
    pub entities_per_realm: usize,
    pub activity_per_character: usize,
    pub chat_per_realm: usize,
}

impl Default for Sizes {
    /// The sizes that meet SPEC Success Criterion 1 with some margin.
    ///
    /// **Inputs:** none. **Output:** default [`Sizes`].
    fn default() -> Sizes {
        Sizes {
            accounts: 2_100,
            guilds_per_realm: 16,
            entities_per_realm: 150,
            activity_per_character: 4,
            chat_per_realm: 800,
        }
    }
}

/// Fixed accounts from the Part 1 mock-ups plus the staff accounts used in the demo:
/// `(nickname, email, role, status)`. Their ids are 1, 2, 3, … in this order.
pub const FIXED_ACCOUNTS: [(&str, &str, &str, &str); 12] = [
    ("AriaStormvale", "aria@woah.test", "player", "active"),
    ("Kelvorn", "kelvorn@woah.test", "player", "active"),
    ("Lunafae", "lunafae@woah.test", "player", "active"),
    ("Grimtusk", "grimtusk@woah.test", "player", "active"),
    ("Nightquill", "nightquill@woah.test", "player", "active"),
    ("Ser Brannoc", "brannoc@woah.test", "player", "active"),
    ("ModEira", "eira@woah.test", "moderator", "active"),
    ("ModTorvin", "torvin@woah.test", "moderator", "active"),
    ("ModSable", "sable@woah.test", "moderator", "active"),
    ("AdminRowan", "rowan@woah.test", "admin", "active"),
    ("AdminVex", "vex@woah.test", "admin", "active"),
    ("Mudfang", "mudfang@woah.test", "player", "banned"),
];

/// Fixed characters from the mock-ups: `(account nickname, realm id, character name, gold, xp scale)`.
const FIXED_CHARACTERS: [(&str, &str, &str, i64, i16); 10] = [
    ("AriaStormvale", "silverpine", "Aria", 52_310, 95),
    ("AriaStormvale", "silverpine", "Bramblewick", 3_980, 45),
    ("AriaStormvale", "ironhollow", "Ashveil", 1_200, 30),
    ("Kelvorn", "silverpine", "Kelvorn", 18_000, 70),
    ("Lunafae", "stonebrook", "Lunafae", 22_500, 75),
    ("Grimtusk", "ironhollow", "Grimtusk", 9_400, 60),
    ("Nightquill", "ironhollow", "Nightquill", 99_000, 99),
    ("Ser Brannoc", "stonebrook", "Brannoc", 87_000, 98),
    ("ModEira", "silverpine", "Eira", 5_000, 40),
    ("AdminRowan", "silverpine", "Rowan", 5_000, 40),
];

const NICK_START: [&str; 24] = [
    "Ael", "Bran", "Cor", "Dra", "Ely", "Fen", "Gal", "Hal", "Ira", "Jor", "Kae", "Lor", "Mor",
    "Nyx", "Ora", "Pel", "Quin", "Ryn", "Syl", "Tor", "Ulf", "Val", "Wyn", "Zar",
];
const NICK_END: [&str; 20] = [
    "dric", "wyn", "mir", "thas", "riel", "gorn", "vash", "lin", "dor", "wen", "ric", "nor", "las",
    "mund", "ra", "zen", "bek", "tha", "vin", "rok",
];
const CHAR_TITLE: [&str; 12] = [
    "Ash", "Storm", "Iron", "Moon", "Thorn", "Frost", "Ember", "Raven", "Stone", "Silver", "Oak",
    "Mist",
];
const CHAR_TAIL: [&str; 12] = [
    "blade", "song", "heart", "shade", "brook", "fang", "ward", "whisper", "born", "hand", "fall",
    "veil",
];
const GUILD_A: [&str; 10] = [
    "Order",
    "Circle",
    "Legion",
    "Company",
    "Brotherhood",
    "Covenant",
    "Watch",
    "House",
    "Band",
    "Guild",
];
const GUILD_B: [&str; 12] = [
    "the Ember",
    "the Silver Oak",
    "the Raven",
    "the Iron Gate",
    "the Pale Moon",
    "the Thornwall",
    "the Last Light",
    "the Deep Mine",
    "the Storm Coast",
    "the Hollow Crown",
    "the Red Lantern",
    "the Quiet Blade",
];
const ACTIVITY_KINDS: [&str; 5] = ["login", "skill_up", "trade", "combat", "quest"];
const CHAT_LINES: [&str; 16] = [
    "anyone up for the Ashen Drake?",
    "LFG Ironpeak Mines, need a healer",
    "selling oak logs, cheap",
    "gz on 70 mining!",
    "where does the Travelling Smith spawn?",
    "guild recruiting, all levels welcome",
    "brb, dinner",
    "that troll hits hard",
    "Sunken Marsh is packed tonight",
    "who wants to duel at Kingsroad?",
    "thanks for the help earlier",
    "trading cooked fish for ore",
    "the Hollow King is up in Ashfall Crater",
    "lag spike or just me?",
    "good morning realm",
    "gg everyone",
];

/// Generates a unique nickname of 3–16 characters (letters, digits).
///
/// **Inputs:** `rng`; `used` – lower-cased nicknames already taken (updated).
/// **Output:** a new nickname.
fn nickname(rng: &mut StdRng, used: &mut HashSet<String>) -> String {
    loop {
        let mut n = format!(
            "{}{}",
            NICK_START.choose(rng).unwrap(),
            NICK_END.choose(rng).unwrap()
        );
        if rng.random_bool(0.6) {
            n.push_str(&rng.random_range(1..1000).to_string());
        }
        if n.len() <= 16 && used.insert(n.to_lowercase()) {
            return n;
        }
    }
}

/// Generates a character name of at most 20 characters that is unique within one realm.
///
/// **Inputs:** `rng`; `used` – names already taken on that realm (updated).
/// **Output:** a new name.
fn character_name(rng: &mut StdRng, used: &mut HashSet<String>) -> String {
    loop {
        let mut n = format!(
            "{}{}",
            CHAR_TITLE.choose(rng).unwrap(),
            CHAR_TAIL.choose(rng).unwrap()
        );
        if rng.random_bool(0.7) {
            n.push_str(&rng.random_range(1..10_000).to_string());
        }
        if n.len() <= 20 && used.insert(n.clone()) {
            return n;
        }
    }
}

/// Generates 10 skills whose levels go up to about `scale`.
///
/// **Inputs:** `rng`; `scale` – rough maximum level, 1..=99.
/// **Output:** `(skill_id, level, xp)` for every skill in [`SKILLS`].
fn skills(rng: &mut StdRng, scale: i16) -> Vec<(i16, i16, i64)> {
    SKILLS
        .iter()
        .map(|s| {
            let top = rng.random_range(1..=scale.max(1));
            let xp = rng.random_range(0..=xp_for_level(top));
            (s.id, level_for_xp(xp), xp)
        })
        .collect()
}

/// Generates the whole world.
///
/// **Inputs:** `topo` – realms and regions to fill; `sizes` – how much data; `seed` – RNG seed.
/// **Output:** a [`World`]; the same inputs always give the same world.
pub fn generate(topo: &Topology, sizes: Sizes, seed: u64) -> World {
    let mut rng = StdRng::seed_from_u64(seed);
    let realm_ids: Vec<String> = topo.realms().map(|(_, r)| r.id.clone()).collect();
    let region_of: HashMap<String, String> = topo
        .realms()
        .map(|(reg, r)| (r.id.clone(), reg.id.clone()))
        .collect();

    // --- accounts
    let mut used_nicks: HashSet<String> =
        FIXED_ACCOUNTS.iter().map(|a| a.0.to_lowercase()).collect();
    let mut accounts: Vec<Account> = FIXED_ACCOUNTS
        .iter()
        .enumerate()
        .map(|(i, (nick, email, role, status))| Account {
            id: i as i64 + 1,
            nickname: nick.to_string(),
            email: email.to_string(),
            role,
            status,
        })
        .collect();
    while accounts.len() < sizes.accounts {
        let id = accounts.len() as i64 + 1;
        let nickname = nickname(&mut rng, &mut used_nicks);
        let domain = ["mail.test", "post.test", "heroes.test"]
            .choose(&mut rng)
            .unwrap();
        let status = match rng.random_range(0..100) {
            0 => "banned",
            1..=2 => "muted",
            _ => "active",
        };
        let email = format!("{}{}@{}", nickname.to_lowercase(), id, domain);
        accounts.push(Account {
            id,
            nickname,
            email,
            role: "player",
            status,
        });
    }
    let id_of = |nick: &str| accounts.iter().find(|a| a.nickname == nick).unwrap().id;

    // --- friendships (both directions)
    let mut pairs: HashSet<(i64, i64)> = HashSet::new();
    let aria = id_of("AriaStormvale");
    for f in ["Kelvorn", "Lunafae", "Grimtusk"] {
        pairs.insert((aria, id_of(f)));
    }
    let n = accounts.len() as i64;
    for a in (FIXED_ACCOUNTS.len() as i64 + 1)..=n {
        for _ in 0..rng.random_range(0..=4) {
            let b = rng.random_range(1..=n);
            if a != b {
                pairs.insert((a.min(b), a.max(b)));
            }
        }
    }
    let mut friendships: Vec<(i64, i64)> =
        pairs.iter().flat_map(|&(a, b)| [(a, b), (b, a)]).collect();
    friendships.sort_unstable();

    // --- characters
    let mut realms: HashMap<String, RealmData> = realm_ids
        .iter()
        .map(|r| (r.clone(), RealmData::default()))
        .collect();
    let mut used_names: HashMap<String, HashSet<String>> = realm_ids
        .iter()
        .map(|r| (r.clone(), HashSet::new()))
        .collect();
    let mut add_character =
        |rng: &mut StdRng, realm: &str, account_id: i64, name: String, gold: i64, scale: i16| {
            let data = realms.get_mut(realm).unwrap();
            let id = data.characters.len() as i64 + 1;
            let skills = skills(rng, scale);
            data.characters.push(Character {
                id,
                account_id,
                name,
                gold,
                skills,
            });
        };
    for (nick, realm, name, gold, scale) in FIXED_CHARACTERS {
        if realm_ids.iter().any(|r| r == realm) {
            used_names.get_mut(realm).unwrap().insert(name.to_string());
            add_character(&mut rng, realm, id_of(nick), name.to_string(), gold, scale);
        }
    }
    for acc in accounts.iter().skip(FIXED_ACCOUNTS.len()) {
        for _ in 0..rng.random_range(2..=4) {
            let realm = realm_ids.choose(&mut rng).unwrap().clone();
            let name = character_name(&mut rng, used_names.get_mut(&realm).unwrap());
            let gold = rng.random_range(0..50_000);
            let scale = rng.random_range(5..=80);
            add_character(&mut rng, &realm, acc.id, name, gold, scale);
        }
    }

    // --- per-realm guilds, entities, activity, chat
    let admins: Vec<i64> = accounts
        .iter()
        .filter(|a| a.role == "admin")
        .map(|a| a.id)
        .collect();
    for realm in &realm_ids {
        let data = realms.get_mut(realm).unwrap();
        let mut guild_names = HashSet::new();
        while data.guilds.len() < sizes.guilds_per_realm {
            let name = format!(
                "{} of {}",
                GUILD_A.choose(&mut rng).unwrap(),
                GUILD_B.choose(&mut rng).unwrap()
            );
            if guild_names.insert(name.clone()) {
                data.guilds.push(Guild {
                    id: data.guilds.len() as i64 + 1,
                    name,
                    members: Vec::new(),
                });
            }
        }
        for c in &data.characters {
            if rng.random_bool(0.6) {
                let g = rng.random_range(0..data.guilds.len());
                let rank = match data.guilds[g].members.len() {
                    0 => "leader",
                    1 | 2 => "officer",
                    _ => "member",
                };
                data.guilds[g].members.push((c.id, rank));
            }
        }
        for _ in 0..sizes.entities_per_realm {
            let t = ENTITY_TEMPLATES.choose(&mut rng).unwrap();
            let level = (t.base_level + rng.random_range(-5..=5)).clamp(1, 99);
            let by = if rng.random_bool(0.1) {
                admins.choose(&mut rng).copied()
            } else {
                None
            };
            data.entities
                .push((t.id, ZONES.choose(&mut rng).unwrap(), level, by));
        }
        for c in &data.characters {
            for _ in 0..sizes.activity_per_character {
                let kind = *ACTIVITY_KINDS.choose(&mut rng).unwrap();
                let detail = match kind {
                    "login" => "logged in".to_string(),
                    "skill_up" => format!(
                        "{} reached level {}",
                        SKILLS.choose(&mut rng).unwrap().name,
                        rng.random_range(2..99)
                    ),
                    "trade" => format!("traded {} gold", rng.random_range(1..5_000)),
                    "combat" => format!(
                        "defeated {}",
                        ENTITY_TEMPLATES.choose(&mut rng).unwrap().name
                    ),
                    _ => format!("completed a quest in {}", ZONES.choose(&mut rng).unwrap()),
                };
                data.activity.push((
                    c.id,
                    c.account_id,
                    kind,
                    detail,
                    rng.random_range(60..30 * 86_400),
                ));
            }
        }
        let mut chat: Vec<Chat> = (0..sizes.chat_per_realm)
            .map(|_| {
                let c = data.characters.choose(&mut rng).unwrap();
                (
                    c.id,
                    c.account_id,
                    CHAT_LINES.choose(&mut rng).unwrap().to_string(),
                    rng.random_range(60..3 * 86_400),
                )
            })
            .collect();
        // Oldest first, so message ids grow with time.
        chat.sort_by_key(|m| std::cmp::Reverse(m.3));
        data.chat = chat;
    }

    // --- leaderboard: per account and region, the sum of total_xp over that region's realms
    let mut board: HashMap<(i64, String), i64> = HashMap::new();
    for (realm, data) in &realms {
        for c in &data.characters {
            *board
                .entry((c.account_id, region_of[realm].clone()))
                .or_default() += c.total_xp();
        }
    }
    let mut leaderboard: Vec<(i64, String, i64)> =
        board.into_iter().map(|((a, r), xp)| (a, r, xp)).collect();
    leaderboard.sort();

    World {
        accounts,
        friendships,
        realms,
        leaderboard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loads the repo topology for tests.
    fn topo() -> Topology {
        Topology::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../topology.toml"
        )))
        .unwrap()
    }

    /// The same seed produces the same world.
    #[test]
    fn is_deterministic() {
        let a = generate(&topo(), Sizes::default(), 7);
        let b = generate(&topo(), Sizes::default(), 7);
        assert_eq!(
            a.accounts.iter().map(|x| &x.nickname).collect::<Vec<_>>(),
            b.accounts.iter().map(|x| &x.nickname).collect::<Vec<_>>()
        );
        assert_eq!(
            a.realms["silverpine"].characters.len(),
            b.realms["silverpine"].characters.len()
        );
    }

    /// Default sizes meet the SPEC Success Criterion 1 row counts.
    #[test]
    fn meets_volume_targets() {
        let w = generate(&topo(), Sizes::default(), 42);
        let chars: usize = w.realms.values().map(|r| r.characters.len()).sum();
        assert!(w.accounts.len() >= 2_000);
        assert!(chars >= 5_000, "{chars}");
        assert!(chars * SKILLS.len() >= 50_000);
        assert!(w.realms.values().map(|r| r.guilds.len()).sum::<usize>() >= 40);
        assert!(w.realms.values().map(|r| r.entities.len()).sum::<usize>() >= 400);
        assert!(w.realms.values().map(|r| r.activity.len()).sum::<usize>() >= 20_000);
        assert!(w.realms.values().map(|r| r.chat.len()).sum::<usize>() >= 2_000);
        assert_eq!(
            w.accounts.iter().filter(|a| a.role == "moderator").count(),
            3
        );
        assert_eq!(w.accounts.iter().filter(|a| a.role == "admin").count(), 2);
    }

    /// Nicknames, emails and per-realm character names are unique and within the schema's length limits.
    #[test]
    fn names_are_unique_and_fit_the_schema() {
        let w = generate(&topo(), Sizes::default(), 42);
        let nicks: HashSet<_> = w
            .accounts
            .iter()
            .map(|a| a.nickname.to_lowercase())
            .collect();
        let emails: HashSet<_> = w.accounts.iter().map(|a| &a.email).collect();
        assert_eq!(nicks.len(), w.accounts.len());
        assert_eq!(emails.len(), w.accounts.len());
        assert!(
            w.accounts
                .iter()
                .all(|a| (3..=16).contains(&a.nickname.chars().count()))
        );
        for data in w.realms.values() {
            let names: HashSet<_> = data.characters.iter().map(|c| &c.name).collect();
            assert_eq!(names.len(), data.characters.len());
            assert!(
                data.characters
                    .iter()
                    .all(|c| (2..=20).contains(&c.name.chars().count()))
            );
            assert!(data.characters.iter().all(|c| c.skills.len() == 10));
        }
    }

    /// The Part 1 mock-up characters land on their realms (Aria and Bramblewick on Silverpine).
    #[test]
    fn fixed_part1_characters_are_on_their_realms() {
        let w = generate(&topo(), Sizes::default(), 42);
        let sp: Vec<_> = w.realms["silverpine"]
            .characters
            .iter()
            .filter(|c| c.account_id == 1)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(sp, ["Aria", "Bramblewick"]);
        assert!(
            w.realms["stonebrook"]
                .characters
                .iter()
                .any(|c| c.name == "Lunafae")
        );
    }

    /// Friendships are stored in both directions and never with oneself.
    #[test]
    fn friendships_are_symmetric_and_not_self() {
        let w = generate(&topo(), Sizes::default(), 42);
        let set: HashSet<_> = w.friendships.iter().copied().collect();
        assert!(
            w.friendships
                .iter()
                .all(|&(a, b)| a != b && set.contains(&(b, a)))
        );
        assert!(set.contains(&(1, 2)));
    }

    /// No character is a member of two guilds.
    #[test]
    fn guild_members_belong_to_one_guild() {
        let w = generate(&topo(), Sizes::default(), 42);
        for data in w.realms.values() {
            let all: Vec<_> = data
                .guilds
                .iter()
                .flat_map(|g| g.members.iter().map(|m| m.0))
                .collect();
            assert_eq!(all.len(), all.iter().collect::<HashSet<_>>().len());
        }
    }
}
