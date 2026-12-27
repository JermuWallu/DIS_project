//! Static game data (Part 1 Table 2 "Static" group): fully replicated to every realm database
//! by the `patch_static` tool, and read-only during play (Part 1 Table 4).
//!
//! Regions and realms come from `topology.toml`; skills and entity templates are defined here.

/// A skill characters can level. Ids are stable: they are stored in `character_skill`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skill {
    pub id: i16,
    pub name: &'static str,
}

/// A template for world entities that admins (or the system) can spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityTemplate {
    pub id: i32,
    pub name: &'static str,
    /// `monster`, `npc`, `resource` or `object`.
    pub kind: &'static str,
    pub base_level: i32,
    /// The [`NpcRole`] a new NPC starts with; `None` for everything that isn't one.
    pub npc_role: Option<&'static str>,
}

/// The 10 skills every new character starts with at level 1.
pub const SKILLS: [Skill; 10] = [
    Skill {
        id: 1,
        name: "Swordsmanship",
    },
    Skill {
        id: 2,
        name: "Archery",
    },
    Skill {
        id: 3,
        name: "Spellcraft",
    },
    Skill {
        id: 4,
        name: "Defence",
    },
    Skill {
        id: 5,
        name: "Mining",
    },
    Skill {
        id: 6,
        name: "Fishing",
    },
    Skill {
        id: 7,
        name: "Cooking",
    },
    Skill {
        id: 8,
        name: "Smithing",
    },
    Skill {
        id: 9,
        name: "Woodcutting",
    },
    Skill {
        id: 10,
        name: "Alchemy",
    },
];

/// What an NPC says when a player talks to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NpcRole {
    /// Stored in `world_entity.npc_role`.
    pub id: &'static str,
    pub name: &'static str,
    /// What it can say; `{player}`, `{npc}` and `{realm}` stand for the names.
    pub lines: &'static [&'static str],
}

/// The roles an admin can give an NPC. The first is the default.
pub const NPC_ROLES: [NpcRole; 3] = [
    NpcRole {
        id: "greeter",
        name: "Greeter",
        lines: &["Hello, {player}! I'm {npc}. Welcome to {realm}."],
    },
    NpcRole {
        id: "towner",
        name: "Towner",
        lines: &[
            "Fish is dear again this week.",
            "Lovely weather for a walk to the lake.",
            "They say there is a chest behind the southern fence.",
            "My cousin moved to another realm. She writes that it is just like here.",
            "Have you seen the wolves? They come closer every night.",
            "I once knew an adventurer. Then he took up fishing.",
            "Mind the campfire, it never goes out.",
            "The smith hums all day long. All day.",
        ],
    },
    NpcRole {
        id: "soldier",
        name: "Soldier",
        lines: &[
            "Move along. Nothing to see here.",
            "Keep your blade clean and your boots dry.",
            "Twelve years on this road, and still no raise.",
            "Stay out of the south. Something big sleeps there.",
            "The Hollow King? I have never seen him. I intend to keep it that way.",
            "No running near the square!",
            "If one of us falls, another takes over. Those are our orders.",
        ],
    },
];

impl NpcRole {
    /// Something to say.
    ///
    /// **Inputs:** `pick` – any number; the same one gives the same line; `last` – the line said
    /// before, which is not repeated if there is another. **Output:** the line's index.
    pub fn choose(&self, pick: u64, last: Option<usize>) -> usize {
        let n = self.lines.len();
        let i = (pick % n as u64) as usize;
        if last == Some(i) { (i + 1) % n } else { i }
    }
}

/// Looks up an NPC role. **Inputs:** `id`. **Output:** the role, or `None` for an unknown id.
pub fn npc_role(id: &str) -> Option<NpcRole> {
    NPC_ROLES.into_iter().find(|r| r.id == id)
}

/// A template of a monster, resource or object. **Inputs:** its fields. **Output:** the template.
const fn thing(id: i32, name: &'static str, kind: &'static str, base_level: i32) -> EntityTemplate {
    EntityTemplate {
        id,
        name,
        kind,
        base_level,
        npc_role: None,
    }
}

/// A template of an NPC. **Inputs:** `id`, `name`, `role`. **Output:** the template.
const fn npc(id: i32, name: &'static str, role: &'static str) -> EntityTemplate {
    EntityTemplate {
        id,
        name,
        kind: "npc",
        base_level: 1,
        npc_role: Some(role),
    }
}

/// Entity templates for the world editor (Fig 4). Names are invented for WOAH.
pub const ENTITY_TEMPLATES: [EntityTemplate; 14] = [
    thing(1, "Forest Wolf", "monster", 5),
    thing(2, "Cave Troll", "monster", 25),
    thing(3, "Marsh Lurker", "monster", 40),
    thing(4, "Ashen Drake", "monster", 70),
    thing(5, "Hollow King", "monster", 90),
    npc(6, "Village Elder", "greeter"),
    npc(7, "Travelling Smith", "greeter"),
    thing(8, "Iron Vein", "resource", 10),
    thing(9, "Old Oak", "resource", 5),
    thing(10, "Moonpetal Patch", "resource", 30),
    thing(11, "Sealed Chest", "object", 15),
    thing(12, "Waystone Shrine", "object", 1),
    npc(13, "Towner", "towner"),
    npc(14, "Soldier", "soldier"),
];

/// Looks up an entity template. **Inputs:** `id`. **Output:** it, or `None` for an unknown id.
pub fn entity_template(id: i32) -> Option<EntityTemplate> {
    ENTITY_TEMPLATES.into_iter().find(|t| t.id == id)
}

/// Places outside the town that the mock activity log mentions; every realm uses the same names.
pub const ZONES: [&str; 6] = [
    "Whispering Woods",
    "Ironpeak Mines",
    "Sunken Marsh",
    "Ashfall Crater",
    "Old Harbour",
    "Kingsroad",
];

/// Looks up a skill by id.
///
/// **Inputs:** `id` – skill id. **Output:** the skill, or `None` for an unknown id.
pub fn skill(id: i16) -> Option<Skill> {
    SKILLS.iter().copied().find(|s| s.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Skill and template ids and names are unique.
    #[test]
    fn ids_and_names_are_unique() {
        assert_eq!(
            SKILLS.iter().map(|s| s.id).collect::<HashSet<_>>().len(),
            SKILLS.len()
        );
        assert_eq!(
            SKILLS.iter().map(|s| s.name).collect::<HashSet<_>>().len(),
            SKILLS.len()
        );
        assert_eq!(
            ENTITY_TEMPLATES
                .iter()
                .map(|t| t.id)
                .collect::<HashSet<_>>()
                .len(),
            ENTITY_TEMPLATES.len()
        );
        assert_eq!(
            ENTITY_TEMPLATES
                .iter()
                .map(|t| t.name)
                .collect::<HashSet<_>>()
                .len(),
            ENTITY_TEMPLATES.len()
        );
    }

    /// Template kinds and levels satisfy the CHECK constraints in sql/realm.sql.
    #[test]
    fn template_values_fit_the_schema() {
        for t in ENTITY_TEMPLATES {
            assert!(
                ["monster", "npc", "resource", "object"].contains(&t.kind),
                "{}",
                t.name
            );
            assert!((1..=99).contains(&t.base_level), "{}", t.name);
            assert!((2..=20).contains(&t.name.len()), "{}", t.name);
            assert_eq!(t.kind == "npc", t.npc_role.is_some(), "{}", t.name);
            assert!(t.npc_role.is_none_or(|r| npc_role(r).is_some()));
        }
    }

    /// What NPCs say fits into a speech bubble, also with the longest names.
    #[test]
    fn npc_lines_are_short() {
        for (role, line) in NPC_ROLES
            .iter()
            .flat_map(|r| r.lines.iter().map(move |l| (r, l)))
        {
            let longest = "W".repeat(20);
            let text = line
                .replace("{player}", &longest)
                .replace("{npc}", &longest)
                .replace("{realm}", "Silverpine");
            assert!(
                text.len() <= 90 && !text.contains('{'),
                "{}: {text}",
                role.id
            );
        }
    }

    /// Skills are found by id; unknown ids give None.
    #[test]
    fn skill_lookup() {
        assert_eq!(skill(5).unwrap().name, "Mining");
        assert!(skill(99).is_none());
    }
}
