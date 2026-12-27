//! The 2D town (SPEC Decision 10): one map of tiles, shared by the game server (which decides where
//! players may walk and train) and the client (which draws it). Every realm runs its own copy.
//!
//! The map is WOAH's own, written as text; see [`tile_of`] for what each character means.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// The town, one string per row, one character per tile.
const TOWN: [&str; 28] = [
    r#"########################################"#,
    r#"###.........##..........##...........###"#,
    r#"##.................,,.................##"#,
    r#"#.rrrrrrrr""...*...,,..*.....~~~~~~~...#"#,
    r#"#.rrrrrrrr""....*..,,.*.....~~~~~~~~~..#"#,
    r#"#.rr.P..rr"".......,,.......~~~~~~~~~..#"#,
    r#"#....,,.....RRRRR..,,..RRRRR~~~~~~~~~..#"#,
    r#"#....,,.....RRRRR..,,..RRRRR~~~~~~~~~..#"#,
    r#"#."".,,.....HHDHH..,,..HHDHH.~~~~~~~...#"#,
    r#"#."".,,....a..,....,,....,....,W.......#"#,
    r#"#.""*,,.*..I,,,....,,....,,Lo.,,.......#"#,
    r#"#....,,......,,,,,,,,,,,,,,...,,,Mc....#"#,
    r#"#..*.,,..*...,,,,,,,,,,,,,,..*,,.......#"#,
    r#"#....,,......,,,p,,,,,,p,,,...,,...*...#"#,
    r#"#..,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,..#"#,
    r#"#..,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,..#"#,
    r#"#.......,,...,,kC,,,@,,,,,,....,,."""..#"#,
    r#"#...*...,,.*.,,,,,,,,,,p,,,.*..,,.""*..#"#,
    r#"#.......,,...,,,,,,,,,,,,,,....,,......#"#,
    r#"#..RRRRR,,.........,,.....fffff,,fffff.#"#,
    r#"#..RRRRR,,.........,,""""......,,......#"#,
    r#"#..HHDHH,,...#.....,,""""..dS,,,,A..t..#"#,
    r#"#....,,,,,..#......,,.*.......,,.......#"#,
    r#"#.#......,.#..#..*.,,..*...sV,,........#"#,
    r#"#..#.#.#.T#..#.#...,,.....ffffffffffff.#"#,
    r#"##..#...#..#.......,,.................##"#,
    r#"###.............#......##............###"#,
    r#"########################################"#,
];

/// A walking direction (also the way a player faces).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Up,
    #[default]
    Down,
    Left,
    Right,
}

impl Dir {
    /// All four directions.
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    /// The step one tile in this direction. **Inputs:** `self`. **Output:** `(dx, dy)`; y grows down.
    pub fn delta(self) -> (i32, i32) {
        match self {
            Dir::Up => (0, -1),
            Dir::Down => (0, 1),
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
        }
    }
}

/// What is on a tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    Grass,
    TallGrass,
    Flowers,
    Path,
    Tree,
    Water,
    Rock,
    Fence,
    Roof,
    Wall,
    Door,
    /// Stone pedestal on the square; an admin sees a database crystal on each (Task 20).
    Pedestal,
    /// Something that belongs to a training tile, e.g. the anvil (the character is the map symbol).
    Prop(char),
    /// Standing here lets a player train this skill (`skill_id`).
    Train(i16),
}

impl Tile {
    /// Whether players can enter the tile. **Inputs:** `self`. **Output:** `true` if walkable.
    pub fn walkable(self) -> bool {
        matches!(
            self,
            Tile::Grass | Tile::TallGrass | Tile::Flowers | Tile::Path | Tile::Train(_)
        )
    }
}

/// Translates one map character.
///
/// **Inputs:** `c`. **Output:** the tile; unknown characters are grass (a test forbids them).
fn tile_of(c: char) -> Tile {
    match c {
        '"' => Tile::TallGrass,
        '*' => Tile::Flowers,
        ',' | '@' => Tile::Path,
        '#' => Tile::Tree,
        '~' => Tile::Water,
        'r' => Tile::Rock,
        'f' => Tile::Fence,
        'R' => Tile::Roof,
        'H' => Tile::Wall,
        'D' => Tile::Door,
        'p' => Tile::Pedestal,
        // dummy, target, arcane stone, shield post, campfire, anvil, cauldron
        'd' | 't' | 'c' | 's' | 'k' | 'a' | 'o' => Tile::Prop(c),
        // Training tiles, in skill id order (see `static_data::SKILLS`).
        'S' => Tile::Train(1),
        'A' => Tile::Train(2),
        'M' => Tile::Train(3),
        'V' => Tile::Train(4),
        'P' => Tile::Train(5),
        'W' => Tile::Train(6),
        'C' => Tile::Train(7),
        'I' => Tile::Train(8),
        'T' => Tile::Train(9),
        'L' => Tile::Train(10),
        _ => Tile::Grass,
    }
}

/// The largest part of the town a client shows, in tiles across and down. It zooms in rather than
/// show more, because the server doesn't say what happens further away.
pub const VIEW: (i32, i32) = (24, 17);

/// How far a player sees others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sight {
    /// This many tiles beyond the edges of the largest view, at least 1: while somebody walks, their
    /// window is up to a tile behind.
    Beyond(i32),
    /// The whole town.
    All,
}

impl Sight {
    /// Reads a setting.
    ///
    /// **Inputs:** `text` – a number of tiles, at least 1, or `all`. **Output:** the sight, `None` if
    /// it is neither.
    pub fn parse(text: &str) -> Option<Sight> {
        match text.trim() {
            "all" => Some(Sight::All),
            n => n.parse().ok().filter(|n| *n >= 1).map(Sight::Beyond),
        }
    }
}

/// A parsed map.
#[derive(Debug, Clone)]
pub struct Map {
    pub width: i32,
    pub height: i32,
    tiles: Vec<Tile>,
    /// Where new characters start.
    pub spawn: (i32, i32),
    /// The three pedestals on the square, for primary, standby and replica.
    pub pedestals: Vec<(i32, i32)>,
    /// Tiles that are taken by an entity.
    obstacles: HashSet<(i32, i32)>,
}

impl Map {
    /// Parses a map from rows of equal length with one `@` (the spawn).
    ///
    /// **Inputs:** `rows`. **Output:** the map.
    fn parse(rows: &[&str]) -> Map {
        let mut map = Map {
            width: rows[0].chars().count() as i32,
            height: rows.len() as i32,
            tiles: Vec::new(),
            spawn: (1, 1),
            pedestals: Vec::new(),
            obstacles: HashSet::new(),
        };
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                let at = (x as i32, y as i32);
                let tile = tile_of(c);
                if c == '@' {
                    map.spawn = at;
                }
                if tile == Tile::Pedestal {
                    map.pedestals.push(at);
                }
                map.tiles.push(tile);
            }
        }
        map
    }

    /// The tile at a position. **Inputs:** `x`, `y`. **Output:** the tile; outside the map a tree.
    pub fn tile(&self, x: i32, y: i32) -> Tile {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.tiles[(y * self.width + x) as usize]
        } else {
            Tile::Tree
        }
    }

    /// Whether a player may stand at a position. **Inputs:** `x`, `y`. **Output:** `true` if so.
    pub fn walkable(&self, x: i32, y: i32) -> bool {
        self.tile(x, y).walkable() && !self.obstacles.contains(&(x, y))
    }

    /// Puts entities in the way, instead of the ones before.
    ///
    /// **Inputs:** `at` – the tiles they stand on. **Output:** none.
    pub fn set_obstacles(&mut self, at: impl IntoIterator<Item = (i32, i32)>) {
        self.obstacles = at.into_iter().collect();
    }

    /// Whether somebody sees what is at another position. What they see is a window around them that
    /// stops at the edges of the map, like the client's camera.
    ///
    /// **Inputs:** `eye` – where they stand; `at`; `sight`. **Output:** `true` if so.
    pub fn sees(&self, eye: (i32, i32), at: (i32, i32), sight: Sight) -> bool {
        let Sight::Beyond(margin) = sight else {
            return true;
        };
        let axis = |eye: i32, at: i32, view: i32, size: i32| {
            // In half tiles: the window is centred on the middle of the player's tile.
            let first = (2 * eye + 1 - view).clamp(0, (2 * (size - view)).max(0));
            let (from, to) = (first.div_euclid(2), (first + 2 * view + 1).div_euclid(2));
            (from.saturating_sub(margin)..to.saturating_add(margin)).contains(&at)
        };
        axis(eye.0, at.0, VIEW.0, self.width) && axis(eye.1, at.1, VIEW.1, self.height)
    }

    /// Whether an admin may put something at a position: on open ground, but not on a training tile
    /// or the spawn, which players need.
    ///
    /// **Inputs:** `x`, `y`. **Output:** `true` if so; whether the tile is taken is not checked.
    pub fn can_build(&self, x: i32, y: i32) -> bool {
        self.walkable(x, y) && self.skill_at(x, y).is_none() && (x, y) != self.spawn
    }

    /// The skill that can be trained at a position. **Inputs:** `x`, `y`. **Output:** its id, if any.
    pub fn skill_at(&self, x: i32, y: i32) -> Option<i16> {
        match self.tile(x, y) {
            Tile::Train(id) => Some(id),
            _ => None,
        }
    }

    /// The position of the tile where a skill is trained.
    ///
    /// **Inputs:** `skill_id`. **Output:** its position, or `None` for an unknown skill.
    pub fn training_tile(&self, skill_id: i16) -> Option<(i32, i32)> {
        let i = self
            .tiles
            .iter()
            .position(|t| *t == Tile::Train(skill_id))? as i32;
        Some((i % self.width, i / self.width))
    }
}

/// The town map, parsed once. **Inputs:** none. **Output:** the map.
pub fn town() -> &'static Map {
    static MAP: LazyLock<Map> = LazyLock::new(|| Map::parse(&TOWN));
    &MAP
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::static_data::SKILLS;

    /// Every row has the same width and uses only known characters; there is one spawn.
    #[test]
    fn map_is_well_formed() {
        let known = "\"*,@#~rfRHDpdtcskaoSAMVPWCITL.";
        for (y, row) in TOWN.iter().enumerate() {
            assert_eq!(row.chars().count(), 40, "row {y}");
            assert!(row.chars().all(|c| known.contains(c)), "row {y}");
        }
        assert_eq!(TOWN.concat().matches('@').count(), 1);
        assert_eq!(town().pedestals.len(), 3);
    }

    /// Nobody can walk off the map: the whole border is blocked, and so is everything outside.
    #[test]
    fn border_is_closed() {
        let m = town();
        for x in 0..m.width {
            assert!(!m.walkable(x, 0) && !m.walkable(x, m.height - 1));
        }
        for y in 0..m.height {
            assert!(!m.walkable(0, y) && !m.walkable(m.width - 1, y));
        }
        assert!(!m.walkable(-1, 5) && !m.walkable(5, m.height));
    }

    /// Entities block their tile until they are gone; nothing can be built on the tiles players need.
    #[test]
    fn entities_are_in_the_way() {
        let mut m = town().clone();
        assert!(m.walkable(36, 9) && m.can_build(36, 9));
        m.set_obstacles([(36, 9)]);
        assert!(!m.walkable(36, 9) && !m.can_build(36, 9));
        assert!(m.walkable(35, 9));
        m.set_obstacles([]);
        assert!(m.walkable(36, 9));
        let plate = m.training_tile(3).unwrap();
        for (x, y) in [m.spawn, plate, (0, 0), (-1, 5)] {
            assert!(!m.can_build(x, y), "{x}, {y}");
        }
    }

    /// Each of the 10 skills has exactly one training tile, and it can be reached from the spawn.
    #[test]
    fn every_training_tile_is_reachable() {
        let m = town();
        let mut seen = HashSet::from([m.spawn]);
        let mut queue = VecDeque::from([m.spawn]);
        while let Some((x, y)) = queue.pop_front() {
            for d in Dir::ALL {
                let next = (x + d.delta().0, y + d.delta().1);
                if m.walkable(next.0, next.1) && seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        for s in SKILLS {
            let at = m
                .training_tile(s.id)
                .unwrap_or_else(|| panic!("no tile for {}", s.name));
            assert!(seen.contains(&at), "{} at {at:?}", s.name);
            assert_eq!(m.skill_at(at.0, at.1), Some(s.id));
        }
        let tiles = m
            .tiles
            .iter()
            .filter(|t| matches!(t, Tile::Train(_)))
            .count();
        assert_eq!(tiles, SKILLS.len());
        assert_eq!(m.training_tile(99), None);
    }

    /// The window follows the player and stops at the edges of the map; the margin comes on top.
    #[test]
    fn sight_ends_beyond_the_window() {
        let m = town();
        let across = |x: i32, sight| -> (i32, i32) {
            let seen: Vec<i32> = (0..m.width)
                .filter(|at| m.sees((x, 14), (*at, 14), sight))
                .collect();
            assert_eq!(seen.len() as i32, seen[seen.len() - 1] - seen[0] + 1);
            (seen[0], seen[seen.len() - 1])
        };
        assert_eq!(across(1, Sight::Beyond(1)), (0, 24), "left edge");
        assert_eq!(across(20, Sight::Beyond(1)), (7, 33), "12 each way, and 1");
        assert_eq!(across(20, Sight::Beyond(3)), (5, 35));
        assert_eq!(across(38, Sight::Beyond(1)), (15, 39), "right edge");
        assert_eq!(across(1, Sight::Beyond(i32::MAX)), (0, 39));
        assert_eq!(across(1, Sight::All), (0, 39));
        assert!(m.sees((20, 14), (20, 5), Sight::Beyond(1)));
        assert!(!m.sees((20, 14), (20, 4), Sight::Beyond(1)));
    }

    /// Settings are a number of tiles from 1, or `all`.
    #[test]
    fn sight_settings() {
        assert_eq!(Sight::parse("all"), Some(Sight::All));
        assert_eq!(Sight::parse(" 4 "), Some(Sight::Beyond(4)));
        for wrong in ["", "0", "-3", "far", "1.5", "ALL OF IT"] {
            assert_eq!(Sight::parse(wrong), None, "{wrong}");
        }
    }
}
