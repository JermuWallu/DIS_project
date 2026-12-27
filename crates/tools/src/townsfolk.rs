//! The people, monsters and things that stand in a freshly seeded town.
//!
//! The same places are used on every realm, with names of their own, and a few more monsters and
//! resources stand in the wild, elsewhere on each realm.

use common::map::{Map, Tile};
use common::static_data::{ENTITY_TEMPLATES, entity_template};
use rand::RngExt;
use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};

/// A world entity to be written by `seed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    pub template_id: i32,
    /// `None`: the template's name.
    pub name: Option<&'static str>,
    pub x: i32,
    pub y: i32,
    pub level: i32,
    pub npc_role: Option<&'static str>,
    /// `None`: the system.
    pub spawned_by: Option<i64>,
}

/// Where the town's own inhabitants stand: `(template id, x, y)`.
const PLACES: [(i32, i32, i32); 20] = [
    (6, 22, 12),  // the elder on the square
    (7, 10, 9),   // the smith by the anvil
    (13, 14, 18), // towners on the square, by the lake and in the south
    (13, 26, 12),
    (13, 33, 10),
    (13, 24, 22),
    (14, 18, 10), // soldiers on both sides of the road north
    (14, 21, 10),
    (1, 6, 25), // wolves in the woods
    (1, 12, 25),
    (2, 2, 7),   // the troll near the mine
    (3, 27, 5),  // the lurker at the lake
    (4, 36, 23), // the drake in the south-east
    (5, 33, 25), // the king behind the fence, with his chest
    (11, 36, 25),
    (8, 4, 2),
    (9, 25, 2),
    (10, 35, 12),
    (10, 3, 18),
    (12, 10, 12),
];

/// How many more monsters and resources stand in the wild.
const IN_THE_WILD: usize = 6;

/// Names for NPCs, at most 20 characters like every name.
const NAMES: [&str; 18] = [
    "Maren",
    "Old Hobb",
    "Tilda",
    "Corvin",
    "Brida",
    "Osric",
    "Wenna",
    "Fenn",
    "Sister Ilse",
    "Garrick",
    "Mirela",
    "Tobin",
    "Hesper",
    "Aldric",
    "Runa",
    "Pell",
    "Yorick",
    "Dagny",
];

/// Fills a town.
///
/// **Inputs:** `map`; `rng`; `admins` – account ids, some of whom have placed something.
/// **Output:** the entities, each on a tile of its own; every way in the town stays open.
pub fn populate(map: &Map, rng: &mut StdRng, admins: &[i64]) -> Vec<Entity> {
    let mut names = NAMES;
    names.shuffle(rng);
    let mut names = names.into_iter();
    let mut out: Vec<Entity> = Vec::new();
    let mut place = |out: &mut Vec<Entity>, rng: &mut StdRng, id: i32, (x, y): (i32, i32)| {
        let template = entity_template(id).expect("a known template");
        let npc = template.npc_role.is_some();
        let level = template.base_level + rng.random_range(-5..=5);
        out.push(Entity {
            template_id: id,
            // Soldiers do their duty without a name.
            name: (npc && id != 14).then(|| names.next().expect("enough names")),
            x,
            y,
            level: if npc { 1 } else { level.clamp(1, 99) },
            npc_role: template.npc_role,
            spawned_by: admins.choose(rng).copied().filter(|_| rng.random_bool(0.2)),
        });
    };
    for (id, x, y) in PLACES {
        place(&mut out, rng, id, (x, y));
    }
    let wild: Vec<i32> = ENTITY_TEMPLATES
        .iter()
        .filter(|t| t.kind == "resource" || (t.kind == "monster" && t.base_level < 50))
        .map(|t| t.id)
        .collect();
    while out.len() < PLACES.len() + IN_THE_WILD {
        let (x, y) = (
            rng.random_range(1..map.width - 1),
            rng.random_range(1..map.height - 1),
        );
        // With open grass all around it nothing is ever cut off.
        let open = (-1..=1).all(|dx| {
            (-1..=1).all(|dy| {
                let at = (x + dx, y + dy);
                map.can_build(at.0, at.1) && !out.iter().any(|e| (e.x, e.y) == at)
            })
        });
        // The square and the roads belong to the players.
        let on_square = (13..=26).contains(&x) && (11..=18).contains(&y);
        let on_road = map.tile(x, y) == Tile::Path;
        if open && !on_square && !on_road {
            let id = *wild.choose(rng).expect("there are templates");
            place(&mut out, rng, id, (x, y));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use common::map::town;
    use common::static_data::SKILLS;
    use rand::SeedableRng;

    use super::*;
    use crate::crowd::Route;

    /// Everything stands on open ground of its own, for many different towns.
    #[test]
    fn everything_has_a_free_tile() {
        for seed in 0..50 {
            let all = populate(town(), &mut StdRng::seed_from_u64(seed), &[10]);
            assert_eq!(all.len(), PLACES.len() + IN_THE_WILD);
            let tiles: HashSet<_> = all.iter().map(|e| (e.x, e.y)).collect();
            assert_eq!(tiles.len(), all.len(), "one entity per tile");
            for e in &all {
                assert!(town().can_build(e.x, e.y), "{e:?}");
                assert!((1..=99).contains(&e.level), "{e:?}");
                let template = entity_template(e.template_id).unwrap();
                assert_eq!(e.npc_role.is_some(), template.kind == "npc", "{e:?}");
            }
        }
    }

    /// Although nobody can walk through them, players reach every training tile, and somebody can
    /// stand next to every NPC to talk.
    #[test]
    fn nothing_is_cut_off() {
        for seed in 0..50 {
            let all = populate(town(), &mut StdRng::seed_from_u64(seed), &[]);
            let mut map = town().clone();
            map.set_obstacles(all.iter().map(|e| (e.x, e.y)));
            for s in SKILLS {
                let way = Route::new(&map, map.training_tile(s.id).unwrap());
                assert_ne!(way.left(map.spawn), u32::MAX, "{} (seed {seed})", s.name);
            }
            let from_spawn = Route::new(&map, map.spawn);
            for e in all.iter().filter(|e| e.npc_role.is_some()) {
                let beside = [(0, 1), (0, -1), (1, 0), (-1, 0)]
                    .map(|(dx, dy)| from_spawn.left((e.x + dx, e.y + dy)));
                assert!(beside.iter().any(|steps| *steps != u32::MAX), "{e:?}");
            }
        }
    }
}
