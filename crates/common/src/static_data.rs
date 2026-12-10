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

/// Entity templates for the world editor (Fig 4). Names are invented for WOAH.
pub const ENTITY_TEMPLATES: [EntityTemplate; 12] = [
    EntityTemplate {
        id: 1,
        name: "Forest Wolf",
        kind: "monster",
        base_level: 5,
    },
    EntityTemplate {
        id: 2,
        name: "Cave Troll",
        kind: "monster",
        base_level: 25,
    },
    EntityTemplate {
        id: 3,
        name: "Marsh Lurker",
        kind: "monster",
        base_level: 40,
    },
    EntityTemplate {
        id: 4,
        name: "Ashen Drake",
        kind: "monster",
        base_level: 70,
    },
    EntityTemplate {
        id: 5,
        name: "Hollow King",
        kind: "monster",
        base_level: 90,
    },
    EntityTemplate {
        id: 6,
        name: "Village Elder",
        kind: "npc",
        base_level: 1,
    },
    EntityTemplate {
        id: 7,
        name: "Travelling Smith",
        kind: "npc",
        base_level: 1,
    },
    EntityTemplate {
        id: 8,
        name: "Iron Vein",
        kind: "resource",
        base_level: 10,
    },
    EntityTemplate {
        id: 9,
        name: "Old Oak",
        kind: "resource",
        base_level: 5,
    },
    EntityTemplate {
        id: 10,
        name: "Moonpetal Patch",
        kind: "resource",
        base_level: 30,
    },
    EntityTemplate {
        id: 11,
        name: "Sealed Chest",
        kind: "object",
        base_level: 15,
    },
    EntityTemplate {
        id: 12,
        name: "Waystone Shrine",
        kind: "object",
        base_level: 1,
    },
];

/// Zones that world entities are placed in; every realm uses the same zone names.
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
        }
    }

    /// Skills are found by id; unknown ids give None.
    #[test]
    fn skill_lookup() {
        assert_eq!(skill(5).unwrap().name, "Mining");
        assert!(skill(99).is_none());
    }
}
