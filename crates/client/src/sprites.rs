//! Pixel art of the 2D town, drawn in code: 16×16 tiles and characters in the style of old
//! handheld games. All of it is WOAH's own; there are no image files.

use common::map::{Dir, Tile};
use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, TextureOptions, pos2};

/// Side of a sprite in pixels.
pub const SIZE: usize = 16;

/// Shorthand for an opaque colour. **Inputs:** `hex` – `0xRRGGBB`. **Output:** the colour.
const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const OUTLINE: Color32 = rgb(0x1E1B2A);
const GRASS: Color32 = rgb(0x63B34E);
const GRASS_DARK: Color32 = rgb(0x4F9A40);
const GRASS_LIGHT: Color32 = rgb(0x7CC863);
const PATH: Color32 = rgb(0xDCC48C);
const PATH_DARK: Color32 = rgb(0xC6AB70);
const WOOD: Color32 = rgb(0x8A5A32);
const WOOD_DARK: Color32 = rgb(0x64401F);
const STONE: Color32 = rgb(0xA2A5AD);
const STONE_DARK: Color32 = rgb(0x74777F);
const STONE_LIGHT: Color32 = rgb(0xC9CCD2);

/// A 16×16 picture being drawn.
#[derive(Clone)]
pub struct Sprite([Color32; SIZE * SIZE]);

impl Sprite {
    /// An empty, transparent sprite. **Inputs:** none. **Output:** the sprite.
    fn empty() -> Sprite {
        Sprite([Color32::TRANSPARENT; SIZE * SIZE])
    }

    /// Builds a sprite from 16 rows of letters.
    ///
    /// **Inputs:** `rows`; `palette` – the colour of each letter as `0xRRGGBB`; other letters stay
    /// transparent. **Output:** the sprite.
    pub fn from_rows(rows: &[&str; SIZE], palette: &[(char, u32)]) -> Sprite {
        let mut s = Sprite::empty();
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                if let Some((_, hex)) = palette.iter().find(|(p, _)| *p == c) {
                    s.px(x as i32, y as i32, rgb(*hex));
                }
            }
        }
        s
    }

    /// Paints one pixel; outside the sprite nothing happens. **Inputs:** `x`, `y`, `c`. **Output:** none.
    fn px(&mut self, x: i32, y: i32, c: Color32) {
        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
            self.0[y as usize * SIZE + x as usize] = c;
        }
    }

    /// Paints a filled rectangle, corners included.
    ///
    /// **Inputs:** `x0`, `y0`, `x1`, `y1`, `c`. **Output:** the sprite, for chaining.
    fn rect(mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Color32) -> Sprite {
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.px(x, y, c);
            }
        }
        self
    }

    /// Paints a filled ellipse.
    ///
    /// **Inputs:** `cx`, `cy` – centre; `rx`, `ry` – radii; `c`. **Output:** the sprite.
    fn disc(mut self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color32) -> Sprite {
        for y in 0..SIZE as i32 {
            for x in 0..SIZE as i32 {
                let (dx, dy) = ((x as f32 - cx) / rx, (y as f32 - cy) / ry);
                if dx * dx + dy * dy <= 1.0 {
                    self.px(x, y, c);
                }
            }
        }
        self
    }

    /// Paints single pixels. **Inputs:** `points`, `c`. **Output:** the sprite.
    fn dots(mut self, points: &[(i32, i32)], c: Color32) -> Sprite {
        for (x, y) in points {
            self.px(*x, *y, c);
        }
        self
    }

    /// The sprite mirrored left to right. **Inputs:** `self`. **Output:** the mirrored sprite.
    fn mirrored(&self) -> Sprite {
        let mut out = self.clone();
        for y in 0..SIZE {
            for x in 0..SIZE {
                out.0[y * SIZE + x] = self.0[y * SIZE + SIZE - 1 - x];
            }
        }
        out
    }
}

/// Grass in one of three variants. **Inputs:** `variant`. **Output:** the sprite.
fn grass(variant: usize) -> Sprite {
    let s = Sprite::empty().rect(0, 0, 15, 15, GRASS);
    match variant {
        0 => s
            .dots(
                &[(3, 4), (4, 3), (5, 4), (11, 11), (12, 10), (13, 11)],
                GRASS_DARK,
            )
            .dots(&[(4, 4), (12, 11)], GRASS_LIGHT),
        1 => s
            .dots(
                &[(9, 3), (10, 2), (11, 3), (2, 12), (3, 11), (4, 12)],
                GRASS_DARK,
            )
            .dots(&[(7, 8), (14, 14)], GRASS_LIGHT),
        _ => s.dots(&[(6, 7), (13, 4), (2, 2), (9, 13)], GRASS_LIGHT),
    }
}

/// A tile that belongs to a training spot. **Inputs:** `c` – map symbol. **Output:** the sprite.
fn prop(c: char) -> Sprite {
    let g = grass(2);
    match c {
        // Straw training dummy.
        'd' => g
            .rect(7, 9, 8, 15, WOOD_DARK)
            .rect(2, 7, 13, 8, WOOD)
            .rect(5, 5, 10, 11, rgb(0xD9B65A))
            .rect(5, 8, 10, 8, rgb(0xA98432))
            .disc(7.5, 3.0, 2.6, 2.6, rgb(0xE8CB78)),
        // Archery target.
        't' => g
            .rect(4, 12, 5, 15, WOOD_DARK)
            .rect(10, 12, 11, 15, WOOD_DARK)
            .disc(7.5, 7.0, 6.6, 6.6, OUTLINE)
            .disc(7.5, 7.0, 5.8, 5.8, rgb(0xF2EFE4))
            .disc(7.5, 7.0, 4.2, 4.2, rgb(0x4C84C8))
            .disc(7.5, 7.0, 2.4, 2.4, rgb(0xD84B4B))
            .rect(7, 6, 8, 7, rgb(0xF3D35B)),
        // Arcane stone with a glowing rune.
        'c' => g
            .disc(7.5, 9.5, 5.6, 6.4, OUTLINE)
            .disc(7.5, 9.5, 4.8, 5.6, rgb(0x6B6480))
            .rect(7, 5, 8, 13, rgb(0xC79BFF))
            .rect(5, 8, 10, 9, rgb(0xC79BFF))
            .rect(7, 8, 8, 9, Color32::WHITE),
        // Shield on a post.
        's' => g
            .rect(7, 11, 8, 15, WOOD_DARK)
            .rect(3, 2, 12, 8, OUTLINE)
            .disc(7.5, 8.0, 4.9, 4.6, OUTLINE)
            .rect(4, 3, 11, 8, rgb(0x3F74B5))
            .disc(7.5, 8.0, 3.9, 3.6, rgb(0x3F74B5))
            .rect(7, 3, 8, 11, rgb(0xE8C06A))
            .rect(4, 6, 11, 7, rgb(0xE8C06A)),
        // Campfire.
        'k' => g
            .disc(7.5, 12.0, 6.5, 3.2, STONE_DARK)
            .disc(7.5, 12.0, 5.0, 2.2, rgb(0x3A2A20))
            .rect(4, 11, 11, 12, WOOD)
            .disc(7.5, 8.0, 3.6, 4.6, rgb(0xE8622C))
            .disc(7.5, 9.0, 2.4, 3.2, rgb(0xF7B733))
            .rect(7, 9, 8, 11, rgb(0xFFF1B0)),
        // Anvil on a block.
        'a' => g
            .rect(4, 11, 11, 15, WOOD_DARK)
            .rect(5, 11, 10, 14, WOOD)
            .rect(2, 5, 13, 8, OUTLINE)
            .rect(3, 6, 13, 7, rgb(0x6A7080))
            .rect(5, 9, 10, 10, rgb(0x4A4F5C))
            .rect(3, 6, 13, 6, rgb(0x9AA1B2)),
        // Cauldron with a green brew.
        'o' => g
            .rect(3, 14, 4, 15, OUTLINE)
            .rect(11, 14, 12, 15, OUTLINE)
            .disc(7.5, 9.5, 6.4, 5.4, OUTLINE)
            .disc(7.5, 10.0, 5.2, 4.2, rgb(0x3B3F4C))
            .rect(2, 5, 13, 6, OUTLINE)
            .rect(3, 5, 12, 6, rgb(0x6FD36A))
            .dots(&[(5, 4), (9, 3), (10, 4)], rgb(0xA6F09C)),
        _ => g,
    }
}

/// Draws the tile sprites, in the order used by [`tile_index`]. **Inputs:** none. **Output:** them.
fn tile_sprites() -> Vec<Sprite> {
    let path = || {
        Sprite::empty().rect(0, 0, 15, 15, PATH).dots(
            &[(2, 3), (3, 3), (10, 6), (11, 6), (5, 12), (13, 13)],
            PATH_DARK,
        )
    };
    let water = |shift: i32| {
        let mut s = Sprite::empty().rect(0, 0, 15, 15, rgb(0x3E86D0));
        for (row, x) in [(3, 1), (7, 8), (11, 3), (14, 11)] {
            for i in 0..4 {
                s.px((x + i + shift) % 16, row, rgb(0x8CC4F2));
            }
        }
        s
    };
    let roof = |x: i32| {
        let mut s = Sprite::empty().rect(0, 0, 15, 15, rgb(0xB9483E));
        for y in [3, 7, 11, 15] {
            s = s.rect(0, y, 15, y, rgb(0x8E322B));
        }
        for (i, y) in [0, 4, 8, 12].into_iter().enumerate() {
            let off = if i % 2 == 0 { x } else { x + 4 };
            for k in [0, 8] {
                s = s.rect((off + k) % 16, y, (off + k) % 16, y + 2, rgb(0x8E322B));
            }
        }
        s
    };
    let wall = |window: bool| {
        let s = Sprite::empty()
            .rect(0, 0, 15, 15, rgb(0xEBDDB8))
            .rect(0, 0, 15, 1, rgb(0x7A5030))
            .rect(0, 14, 15, 15, STONE_DARK);
        if window {
            s.rect(3, 4, 12, 11, rgb(0x7A5030))
                .rect(4, 5, 11, 10, rgb(0x8CC4F2))
                .rect(7, 5, 8, 10, rgb(0x7A5030))
        } else {
            s
        }
    };
    let mut v = vec![
        grass(0),
        grass(1),
        grass(2),
        // Tall grass.
        {
            let mut s = Sprite::empty().rect(0, 0, 15, 15, rgb(0x4F9A40));
            for (x, y) in [(1, 2), (6, 1), (11, 2), (3, 8), (8, 7), (13, 8)] {
                s = s
                    .rect(x, y + 2, x, y + 5, rgb(0x2F7030))
                    .rect(x + 2, y + 2, x + 2, y + 5, rgb(0x2F7030))
                    .rect(x + 1, y, x + 1, y + 5, rgb(0x79C45E));
            }
            s
        },
        // Flowers.
        {
            let mut s = grass(2);
            for (x, y, c) in [
                (3, 4, 0xE8617A),
                (10, 3, 0xF7D154),
                (6, 11, 0xF7D154),
                (12, 11, 0xE8617A),
            ] {
                s = s
                    .dots(&[(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)], rgb(c))
                    .dots(&[(x, y)], Color32::WHITE);
            }
            s
        },
        path(),
        // Tree.
        grass(2)
            .rect(6, 11, 9, 15, WOOD_DARK)
            .rect(7, 11, 8, 15, WOOD)
            .disc(7.5, 6.5, 8.0, 6.9, rgb(0x1F4A2C))
            .disc(7.5, 6.0, 7.0, 6.0, rgb(0x2F7A3E))
            .disc(6.0, 4.5, 4.4, 3.4, rgb(0x47A052))
            .dots(&[(4, 3), (5, 2), (10, 8), (11, 7), (3, 7)], rgb(0x7CC863)),
        water(0),
        water(3),
        // Rock.
        grass(2)
            .disc(7.5, 9.0, 7.6, 6.4, OUTLINE)
            .disc(7.5, 8.8, 6.8, 5.6, STONE_DARK)
            .disc(6.5, 7.6, 5.2, 4.0, STONE)
            .disc(5.4, 6.4, 2.4, 1.6, STONE_LIGHT),
        // Fence.
        grass(0)
            .rect(0, 6, 15, 7, WOOD)
            .rect(0, 8, 15, 8, WOOD_DARK)
            .rect(0, 11, 15, 12, WOOD)
            .rect(0, 13, 15, 13, WOOD_DARK)
            .rect(2, 3, 4, 15, WOOD)
            .rect(11, 3, 13, 15, WOOD)
            .rect(4, 4, 4, 15, WOOD_DARK)
            .rect(13, 4, 13, 15, WOOD_DARK),
        roof(1),
        wall(false),
        wall(true),
        // Door.
        wall(false)
            .rect(3, 2, 12, 15, WOOD_DARK)
            .rect(4, 3, 11, 15, WOOD)
            .rect(7, 3, 8, 15, WOOD_DARK)
            .dots(&[(10, 9)], rgb(0xE8C06A)),
        // Pedestal.
        path()
            .rect(1, 11, 14, 15, OUTLINE)
            .rect(2, 12, 13, 14, STONE_DARK)
            .rect(3, 6, 12, 11, OUTLINE)
            .rect(4, 7, 11, 11, STONE)
            .rect(4, 7, 11, 7, STONE_LIGHT),
        // Training tile: a plate with golden corners.
        {
            let gold = rgb(0xE0A92E);
            path()
                .rect(1, 1, 5, 2, gold)
                .rect(1, 1, 2, 5, gold)
                .rect(10, 1, 14, 2, gold)
                .rect(13, 1, 14, 5, gold)
                .rect(1, 13, 5, 14, gold)
                .rect(1, 10, 2, 14, gold)
                .rect(10, 13, 14, 14, gold)
                .rect(13, 10, 14, 14, gold)
        },
    ];
    v.extend("dtcskao".chars().map(prop));
    // Shadow under a character.
    v.push(Sprite::empty().disc(7.5, 14.5, 5.0, 1.6, Color32::from_black_alpha(70)));
    // Path without pebbles.
    v.push(Sprite::empty().rect(0, 0, 15, 15, PATH));
    v
}

/// The sprite of a tile.
///
/// **Inputs:** `tile`; `x`, `y` – its position (varies grass and windows); `frame` – 0 or 1, for
/// moving water. **Output:** index into [`tile_sprites`].
fn tile_index(tile: Tile, x: i32, y: i32, frame: usize) -> usize {
    match tile {
        Tile::Grass => [0, 2, 1, 2, 2][((x * 7 + y * 13) % 5) as usize],
        Tile::TallGrass => 3,
        Tile::Flowers => 4,
        Tile::Path if (x * 5 + y * 3) % 7 == 0 => 5,
        Tile::Path => PLAIN_PATH,
        Tile::Tree => 6,
        Tile::Water => 7 + frame,
        Tile::Rock => 9,
        Tile::Fence => 10,
        Tile::Roof => 11,
        Tile::Wall => 12 + (x % 2) as usize,
        Tile::Door => 14,
        Tile::Pedestal => 15,
        Tile::Train(_) => 16,
        Tile::Prop(c) => 17 + "dtcskao".find(c).unwrap_or(0),
    }
}

/// Index of the shadow sprite.
const SHADOW: usize = 24;

/// Index of the path without pebbles, used for most of the path.
const PLAIN_PATH: usize = 25;

// Characters: `o` outline, `h` hair, `s` skin, `e` eye, `c` shirt, `p` trousers, `b` boots.
const FRONT: [&str; 12] = [
    ".....oooooo.....",
    "....ohhhhhho....",
    "...ohhhhhhhho...",
    "..ohhhhhhhhhho..",
    "..ohhsssssshho..",
    "..ohsessssesho..",
    "..oosessssesoo..",
    "....osssssso....",
    "...occcccccco...",
    "..osccccccccso..",
    "..osccccccccso..",
    "...occcccccco...",
];
const BACK: [&str; 12] = [
    ".....oooooo.....",
    "....ohhhhhho....",
    "...ohhhhhhhho...",
    "..ohhhhhhhhhho..",
    "..ohhhhhhhhhho..",
    "..ohhhhhhhhhho..",
    "..oohhhhhhhhoo..",
    "....ohhhhhho....",
    "...occcccccco...",
    "..osccccccccso..",
    "..osccccccccso..",
    "...occcccccco...",
];
const SIDE: [&str; 12] = [
    ".....oooooo.....",
    "....ohhhhhho....",
    "...ohhhhhhhho...",
    "...ohhhhhhhhho..",
    "...osssshhhhho..",
    "...ossesshhhho..",
    "...ossesshhho...",
    "....osssssso....",
    "....occcccco....",
    "....occsscco....",
    "....occsscco....",
    "....occcccco....",
];
const LEGS_STAND: [&str; 4] = [
    "....oppppppo....",
    "....oppooppo....",
    "....obboobbo....",
    ".....oo..oo.....",
];
const LEGS_STEP: [&str; 4] = [
    "....oppppppo....",
    "....oppooppo....",
    "....obbooppo....",
    ".....oo.obbo....",
];
const LEGS_SIDE: [&str; 4] = [
    "....oppppppo....",
    ".....oppppo.....",
    ".....obbbbo.....",
    "......oooo......",
];
const LEGS_SIDE_STEP: [&str; 4] = [
    "....oppppppo....",
    "...oppo.oppo....",
    "...obbo.obbo....",
    "....oo...oo.....",
];

const HAIR: [u32; 7] = [
    0x5A3A22, 0x2B2430, 0xD9A441, 0xA6402B, 0x8C8FA0, 0x3E5F8A, 0x7A3E8C,
];
const SKIN: [u32; 4] = [0xF3CDA4, 0xDDA878, 0xB57B4F, 0x7E5133];
const SHIRT: [u32; 10] = [
    0xC8434A, 0x3F74B5, 0x3F9A5A, 0xE0A92E, 0x8A55B8, 0x2FA3A0, 0xD8743A, 0xD36A9E, 0x5A6478,
    0xE4E1D6,
];
const TROUSERS: [u32; 4] = [0x39435E, 0x5A4632, 0x2F4A3A, 0x4A3550];

/// Builds a character picture from its rows.
///
/// **Inputs:** `body` – upper 12 rows; `legs` – lower 4 rows; `colours` – hair, skin, shirt,
/// trousers. **Output:** the sprite.
fn character(body: &[&str; 12], legs: &[&str; 4], colours: [Color32; 4]) -> Sprite {
    let mut s = Sprite::empty();
    for (y, row) in body.iter().chain(legs).enumerate() {
        for (x, c) in row.chars().enumerate() {
            let colour = match c {
                'o' => OUTLINE,
                'e' => rgb(0x22202C),
                'h' => colours[0],
                's' => colours[1],
                'c' => colours[2],
                'p' => colours[3],
                'b' => rgb(0x4A2F22),
                _ => continue,
            };
            s.px(x as i32, y as i32, colour);
        }
    }
    s
}

/// The look of a character, always the same for the same id.
///
/// **Inputs:** `id`. **Output:** hair, skin, shirt and trouser colours.
fn colours(id: i64) -> [Color32; 4] {
    // A multiplicative hash, so that neighbouring ids look different.
    let h = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20;
    let pick = |list: &[u32], n: u64| rgb(list[(n % list.len() as u64) as usize]);
    [
        pick(&HAIR, h),
        pick(&SKIN, h >> 8),
        pick(&SHIRT, h >> 16),
        pick(&TROUSERS, h >> 24),
    ]
}

/// The look of an NPC, always the same for the same one: soldiers wear a helmet and a red coat, the
/// elder has white hair, and the others look like anybody.
///
/// **Inputs:** `template_id`; `id` – entity. **Output:** as [`colours`].
fn npc_colours(template_id: i32, id: i64) -> [Color32; 4] {
    // Not the look of the player with the same number.
    let [hair, skin, shirt, trousers] = colours(id + 1_000_003);
    match template_id {
        6 => [rgb(0xE9E9EE), skin, rgb(0x5B4A8A), trousers],
        14 => [STONE, skin, rgb(0xA83232), rgb(0x2E3242)],
        _ => [hair, skin, shirt, trousers],
    }
}

/// Draws a character's sheet. **Inputs:** `c` – colours. **Output:** the frames, see
/// [`frame_index`].
fn character_sprites(c: [Color32; 4]) -> Vec<Sprite> {
    let step = character(&FRONT, &LEGS_STEP, c);
    let back_step = character(&BACK, &LEGS_STEP, c);
    let side = character(&SIDE, &LEGS_SIDE, c);
    let side_step = character(&SIDE, &LEGS_SIDE_STEP, c);
    vec![
        character(&BACK, &LEGS_STAND, c),
        back_step.clone(),
        back_step.mirrored(),
        character(&FRONT, &LEGS_STAND, c),
        step.clone(),
        step.mirrored(),
        side.clone(),
        side_step.clone(),
        side_step.clone(),
        side.mirrored(),
        side_step.mirrored(),
        side_step.mirrored(),
    ]
}

/// The frame to show. **Inputs:** `dir`; `phase` – 0 standing, 1 or 2 mid-step. **Output:** index.
fn frame_index(dir: Dir, phase: usize) -> usize {
    let row = match dir {
        Dir::Up => 0,
        Dir::Down => 1,
        Dir::Left => 2,
        Dir::Right => 3,
    };
    row * 3 + phase.min(2)
}

/// Sprites side by side in one texture.
pub struct Sheet {
    texture: TextureHandle,
    count: usize,
}

impl Sheet {
    /// Uploads sprites as one texture. **Inputs:** `ctx`, `name`, `sprites`. **Output:** the sheet.
    pub fn new(ctx: &egui::Context, name: String, sprites: &[Sprite]) -> Sheet {
        let width = SIZE * sprites.len();
        let mut pixels = vec![Color32::TRANSPARENT; width * SIZE];
        for (i, s) in sprites.iter().enumerate() {
            for y in 0..SIZE {
                let to = y * width + i * SIZE;
                pixels[to..to + SIZE].copy_from_slice(&s.0[y * SIZE..(y + 1) * SIZE]);
            }
        }
        let image = ColorImage::new([width, SIZE], pixels);
        Sheet {
            texture: ctx.load_texture(name, image, TextureOptions::NEAREST),
            count: sprites.len(),
        }
    }

    /// Draws one sprite. **Inputs:** `painter`, `index`, `rect`. **Output:** none.
    pub fn draw(&self, painter: &egui::Painter, index: usize, rect: Rect) {
        let n = self.count as f32;
        // A hair inside the sprite's edge, so the neighbour never bleeds in.
        let e = 0.01 / SIZE as f32;
        let uv = Rect::from_min_max(
            pos2((index as f32 + e) / n, e),
            pos2((index as f32 + 1.0 - e) / n, 1.0 - e),
        );
        painter.image(self.texture.id(), rect, uv, Color32::WHITE);
    }
}

/// The town's tile textures.
pub struct TileSet(Sheet);

impl TileSet {
    /// Draws and uploads the tiles. **Inputs:** `ctx`. **Output:** the tile set.
    pub fn new(ctx: &egui::Context) -> TileSet {
        TileSet(Sheet::new(ctx, "tiles".into(), &tile_sprites()))
    }

    /// Draws a map tile.
    ///
    /// **Inputs:** `painter`, `rect`; `tile` at `x`, `y`; `frame` – 0 or 1 for water.
    /// **Output:** none.
    pub fn draw(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        tile: Tile,
        (x, y): (i32, i32),
        frame: usize,
    ) {
        self.0.draw(painter, tile_index(tile, x, y, frame), rect);
    }

    /// Draws a character's shadow. **Inputs:** `painter`, `rect`. **Output:** none.
    pub fn draw_shadow(&self, painter: &egui::Painter, rect: Rect) {
        self.0.draw(painter, SHADOW, rect);
    }
}

/// One character's textures.
pub struct CharacterSheet(Sheet);

impl CharacterSheet {
    /// Draws and uploads a character. **Inputs:** `ctx`, `id`. **Output:** the sheet.
    pub fn new(ctx: &egui::Context, id: i64) -> CharacterSheet {
        CharacterSheet(Sheet::new(
            ctx,
            format!("character-{id}"),
            &character_sprites(colours(id)),
        ))
    }

    /// Draws and uploads an NPC. **Inputs:** `ctx`, `template_id`, `id` – entity. **Output:** the sheet.
    pub fn npc(ctx: &egui::Context, template_id: i32, id: i64) -> CharacterSheet {
        let look = character_sprites(npc_colours(template_id, id));
        CharacterSheet(Sheet::new(ctx, format!("npc-{id}"), &look))
    }

    /// Draws the character. **Inputs:** `painter`, `rect`, `dir`, `phase` – see [`frame_index`].
    /// **Output:** none.
    pub fn draw(&self, painter: &egui::Painter, rect: Rect, dir: Dir, phase: usize) {
        self.0.draw(painter, frame_index(dir, phase), rect);
    }
}

#[cfg(test)]
mod tests {
    use common::map::town;

    use super::*;

    /// Every row of the character art is 16 pixels wide and uses known letters.
    #[test]
    fn character_art_is_well_formed() {
        let bodies = [FRONT, BACK, SIDE];
        let legs = [LEGS_STAND, LEGS_STEP, LEGS_SIDE, LEGS_SIDE_STEP];
        for row in bodies.iter().flatten().chain(legs.iter().flatten()) {
            assert_eq!(row.len(), SIZE, "{row}");
            assert!(row.chars().all(|c| ".ohsecpb".contains(c)), "{row}");
        }
        // 4 directions × standing, step, other step.
        assert_eq!(character_sprites(colours(1)).len(), 12);
    }

    /// Every tile of the town has its own sprite in the sheet.
    #[test]
    fn every_tile_has_a_sprite() {
        assert_eq!(tile_sprites().len(), 26);
        let m = town();
        for y in 0..m.height {
            for x in 0..m.width {
                let i = tile_index(m.tile(x, y), x, y, 1);
                assert!(i < SHADOW || i == PLAIN_PATH);
            }
        }
        assert_eq!(tile_index(Tile::Prop('o'), 0, 0, 0), SHADOW - 1);
    }

    /// Characters keep their look, and a group doesn't look alike.
    #[test]
    fn characters_look_different() {
        assert_eq!(colours(7), colours(7));
        let looks: std::collections::HashSet<_> = (1..=30).map(colours).collect();
        assert!(looks.len() >= 25, "{}", looks.len());
    }
}
