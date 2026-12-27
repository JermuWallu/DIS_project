//! Draws the 2D town and its players, and turns WASD into walking inputs.
//!
//! The server moves players one tile per tick; this module only animates between the positions it
//! sends. It never decides where anybody is.

use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use common::map::{Dir, Tile, VIEW, town};
use common::packet::Update;
use common::static_data::skill;
use common::world_msg::{EntityView, Person, PlayerView, SaveKind, SaveState, TICK_MS};
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Vec2, pos2, vec2};

use crate::crystals::{CRYSTAL_KEY, Crystals};
use crate::entities::{EntityArt, kind};
use crate::sprites::{CharacterSheet, TileSet};
use crate::theme;

/// Time to walk one tile on screen: a tick plus a little, so that an update that arrives slightly
/// late doesn't make players stop between tiles.
const STEP: Duration = Duration::from_millis(TICK_MS + 20);

/// The walking keys.
const KEYS: [(Key, Dir); 4] = [
    (Key::W, Dir::Up),
    (Key::A, Dir::Left),
    (Key::S, Dir::Down),
    (Key::D, Dir::Right),
];

/// Which walking keys are down, the latest last: pressing a second key turns at once, and
/// releasing it continues in the first direction.
#[derive(Default)]
pub struct WalkKeys {
    down: Vec<Dir>,
    /// What the server was last told.
    told: Option<Dir>,
}

impl WalkKeys {
    /// Compares the keys with the last frame.
    ///
    /// **Inputs:** `pressed` – keys that went down since then, also if already released; `down` –
    /// keys held now. **Output:** the walking inputs to send, in order.
    pub fn update(&mut self, pressed: &[Dir], down: &[Dir]) -> Vec<Option<Dir>> {
        let mut out = Vec::new();
        self.down.retain(|d| down.contains(d));
        for d in down {
            if !self.down.contains(d) {
                self.down.push(*d);
            }
        }
        // A tap that was over before this frame still walks one tile.
        for d in pressed.iter().filter(|d| !down.contains(d)) {
            out.push(Some(*d));
            self.told = Some(*d);
        }
        let now = self.down.last().copied();
        if now != self.told {
            out.push(now);
            self.told = now;
        }
        out
    }

    /// Forgets what the server was told (after a reconnect). **Inputs:** `self`. **Output:** none.
    pub fn reset(&mut self) {
        self.told = None;
    }
}

/// Reads the walking keys, unless something else (such as the chat) has the keyboard.
///
/// **Inputs:** `ctx`. **Output:** `(pressed, down)` for [`WalkKeys::update`].
pub fn read_keys(ctx: &egui::Context) -> (Vec<Dir>, Vec<Dir>) {
    if ctx.egui_wants_keyboard_input() {
        return (Vec::new(), Vec::new());
    }
    ctx.input(|i| {
        let pick = |f: &dyn Fn(Key) -> bool| {
            KEYS.iter()
                .filter(|(k, _)| f(*k))
                .map(|(_, d)| *d)
                .collect()
        };
        let down = if i.focused {
            pick(&|k| i.key_down(k))
        } else {
            Vec::new()
        };
        (pick(&|k| i.key_pressed(k)), down)
    })
}

/// The key that uses the tile the player stands on (SPEC Decision 10: E by default).
const ACTION_KEY: Key = Key::E;

/// Whether the action key was pressed, and not into a text field.
///
/// **Inputs:** `ctx`. **Output:** `true` once per press.
pub fn action_pressed(ctx: &egui::Context) -> bool {
    pressed_once(ctx, ACTION_KEY)
}

/// Whether the key that shows or hides the crystals was pressed, and not into a text field.
///
/// **Inputs:** `ctx`. **Output:** `true` once per press.
pub fn crystals_pressed(ctx: &egui::Context) -> bool {
    pressed_once(ctx, CRYSTAL_KEY)
}

/// Whether a key was pressed, and not into a text field.
///
/// **Inputs:** `ctx`, `wanted`. **Output:** `true` once per press.
fn pressed_once(ctx: &egui::Context, wanted: Key) -> bool {
    // Key repeat must not switch things on and off.
    !ctx.egui_wants_keyboard_input()
        && ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key, pressed: true, repeat: false, .. } if *key == wanted)
            })
        })
}

/// What the action key does where the player stands, in the order the server decides it.
///
/// **Inputs:** `me` – the player; `entities` – in the town. **Output:** the prompt, or `None` if
/// there is nothing to do.
fn prompt(me: &PlayerView, entities: &[EntityView]) -> Option<String> {
    let (dx, dy) = me.dir.delta();
    let front = (me.x + dx, me.y + dy);
    let npc = entities
        .iter()
        .find(|e| (e.x, e.y) == front && kind(e) == "npc");
    if let (Some(npc), None) = (npc, me.training) {
        return Some(format!("{}  Talk to {}", ACTION_KEY.name(), npc.name));
    }
    let skill = skill(town().skill_at(me.x, me.y)?)?;
    Some(match me.training {
        Some(_) => format!("{}  Stop training {}", ACTION_KEY.name(), skill.name),
        None => format!("{}  Train {}", ACTION_KEY.name(), skill.name),
    })
}

/// How long a text floats above the player.
const FLOAT_TIME: Duration = Duration::from_millis(1600);

/// Time between two such texts.
const FLOAT_GAP: Duration = Duration::from_millis(70);

/// How long a speech bubble stays.
const BUBBLE_TIME: Duration = Duration::from_secs(6);

/// Most characters of a message shown in a bubble; the chat panel has the rest.
const BUBBLE_CHARS: usize = 90;

/// The text of a speech bubble: long messages are cut.
///
/// **Inputs:** `body`. **Output:** at most [`BUBBLE_CHARS`] characters, plus an ellipsis.
fn bubble_text(body: &str) -> String {
    let mut text: String = body.chars().take(BUBBLE_CHARS).collect();
    if body.chars().count() > BUBBLE_CHARS {
        text.push('…');
    }
    text
}

/// A player on screen.
struct Avatar {
    view: PlayerView,
    /// Where the current step started, in tiles.
    from: Pos2,
    since: Instant,
    /// Alternates the leading foot.
    steps: usize,
}

impl Avatar {
    /// Where the player is drawn now. **Inputs:** `now`. **Output:** the position in tiles.
    fn at(&self, now: Instant) -> Pos2 {
        let t = now.duration_since(self.since).as_secs_f32() / STEP.as_secs_f32();
        let to = pos2(self.view.x as f32, self.view.y as f32);
        self.from.lerp(to, t.min(1.0))
    }

    /// The walking frame to show. **Inputs:** `now`. **Output:** 0 standing, 1 or 2 mid-step.
    fn phase(&self, now: Instant) -> usize {
        let t = now.duration_since(self.since).as_secs_f32() / STEP.as_secs_f32();
        let walking = self.from != pos2(self.view.x as f32, self.view.y as f32);
        if walking && t < 0.6 {
            1 + self.steps % 2
        } else {
            0
        }
    }
}

/// Something that is drawn between the players, by the row it stands on.
enum Standing<'a> {
    /// A pedestal and its database node.
    Crystal((i32, i32), usize),
    Entity(&'a EntityView),
}

impl Standing<'_> {
    /// The tile it stands on. **Inputs:** `self`. **Output:** `(x, y)`.
    fn tile(&self) -> (i32, i32) {
        match self {
            Standing::Crystal(tile, _) => *tile,
            Standing::Entity(e) => (e.x, e.y),
        }
    }
}

/// The town on screen.
pub struct WorldView {
    me: i64,
    /// Everybody in the realm, by character.
    names: HashMap<i64, String>,
    /// Those the server says something about.
    avatars: BTreeMap<i64, Avatar>,
    tiles: TileSet,
    sheets: HashMap<i64, CharacterSheet>,
    /// The people, monsters and things in the town.
    entities: Vec<EntityView>,
    art: EntityArt,
    started: Instant,
    /// What players said last, by character.
    said: HashMap<i64, (Instant, String)>,
    /// What NPCs said last to this player, by entity.
    answers: HashMap<i64, (Instant, String)>,
    /// Texts rising above the player's own character, e.g. "+150 Mining".
    floats: Vec<(Instant, String)>,
    /// Texts so far; spreads them out sideways.
    floated: usize,
    /// Where the marked player was drawn last, with the name tag.
    marked: Option<Rect>,
    /// The realm's databases, for admins.
    pub crystals: Crystals,
}

impl WorldView {
    /// Creates the view. **Inputs:** `ctx`; `me` – the player's own character. **Output:** the view.
    pub fn new(ctx: &egui::Context, me: i64) -> WorldView {
        WorldView {
            me,
            names: HashMap::new(),
            avatars: BTreeMap::new(),
            tiles: TileSet::new(ctx),
            sheets: HashMap::new(),
            entities: Vec::new(),
            art: EntityArt::new(ctx),
            started: Instant::now(),
            said: HashMap::new(),
            answers: HashMap::new(),
            floats: Vec::new(),
            floated: 0,
            marked: None,
            crystals: Crystals::new(ctx),
        }
    }

    /// Forgets all players: a new connection tells everything from the beginning.
    ///
    /// **Inputs:** `self`. **Output:** none.
    pub fn clear(&mut self) {
        self.names.clear();
        self.avatars.clear();
    }

    /// Takes over who has come and who has left.
    ///
    /// **Inputs:** `here`, `left` – from the server. **Output:** none.
    pub fn meet(&mut self, here: Vec<Person>, left: Vec<i64>) {
        for id in left {
            self.names.remove(&id);
        }
        let here = here.into_iter().map(|p| (p.character_id, p.name));
        self.names.extend(here);
        self.sheets.retain(|id, _| self.names.contains_key(id));
    }

    /// Takes over where people are.
    ///
    /// **Inputs:** `update` – what has changed; `now`. **Output:** none.
    pub fn update(&mut self, update: Update, now: Instant) {
        for id in update.gone {
            self.avatars.remove(&id);
        }
        for view in update.players {
            let to = pos2(view.x as f32, view.y as f32);
            let avatar = match self.avatars.remove(&view.character_id) {
                Some(a) if (a.view.x, a.view.y) == (view.x, view.y) => Avatar { view, ..a },
                Some(a) => {
                    let at = a.at(now);
                    // After lost packets several steps come at once. Much further away is no step:
                    // don't slide across the map.
                    let from = if at.distance(to) > 5.0 { to } else { at };
                    Avatar {
                        view,
                        from,
                        since: now,
                        steps: a.steps + 1,
                    }
                }
                None => Avatar {
                    view,
                    from: to,
                    since: now,
                    steps: 0,
                },
            };
            self.avatars.insert(avatar.view.character_id, avatar);
        }
    }

    /// Takes over what stands in the town.
    ///
    /// **Inputs:** `ctx`; `entities` – everything there is. **Output:** none.
    pub fn set_entities(&mut self, ctx: &egui::Context, entities: Vec<EntityView>) {
        self.art.prepare(ctx, &entities);
        self.entities = entities;
    }

    /// The player's own character as the server last sent it. **Inputs:** `self`. **Output:** it.
    pub fn my_view(&self) -> Option<&PlayerView> {
        self.avatars.get(&self.me).map(|a| &a.view)
    }

    /// Lets a text rise above the player's own character. **Inputs:** `text`. **Output:** none.
    pub fn float(&mut self, text: String) {
        // In a rush they rise one after the other, like coins.
        let next = self.floats.last().map(|(t, _)| *t + FLOAT_GAP);
        let start = next.unwrap_or_else(Instant::now).max(Instant::now());
        self.floats.push((start, text));
        self.floated += 1;
    }

    /// Takes over news about a save, for the sparks.
    ///
    /// **Inputs:** `id` – of the save; `by` – character; `kind`, `state`. **Output:** none.
    pub fn save(&mut self, id: u64, by: i64, kind: SaveKind, state: &SaveState) {
        let from = self.avatars.get(&by).map(|a| a.at(Instant::now()));
        self.crystals
            .save(id, from.map(|p| p + vec2(0.5, 0.2)), state);
        if by == self.me {
            self.crystals.remember_own(kind, state);
        }
    }

    /// Shows what a player said in a bubble. **Inputs:** `id`, `body`. **Output:** none.
    pub fn say(&mut self, id: i64, body: &str) {
        self.said.insert(id, (Instant::now(), bubble_text(body)));
    }

    /// Shows what an NPC said to this player in a bubble. **Inputs:** `id` – entity, `text`.
    /// **Output:** none.
    pub fn answer(&mut self, id: i64, text: &str) {
        self.answers.insert(id, (Instant::now(), bubble_text(text)));
    }

    /// A player's name. **Inputs:** `id`. **Output:** the name, or "someone" who has left.
    pub fn name_of(&self, id: i64) -> String {
        self.names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "someone".into())
    }

    /// Whether a player is in the realm. **Inputs:** `id`. **Output:** `true` if so.
    pub fn is_here(&self, id: i64) -> bool {
        self.names.contains_key(&id)
    }

    /// Where the marked player is on the screen. **Inputs:** `self`. **Output:** the space from the
    /// name tag to the feet, also when it lies outside the window; `None` if nobody is marked.
    pub fn marked(&self) -> Option<Rect> {
        self.marked
    }

    /// How many players are in the realm. **Inputs:** `self`. **Output:** the count.
    pub fn population(&self) -> usize {
        self.names.len()
    }

    /// Draws the town in all the space of `ui`.
    ///
    /// **Inputs:** `ui`; `selected` – a player to mark.
    /// **Output:** after a click, the other player who was clicked, or `Some(None)` for a click on
    /// the ground.
    pub fn show(&mut self, ui: &mut egui::Ui, selected: Option<i64>) -> Option<Option<i64>> {
        let now = Instant::now();
        let (area, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, Color32::BLACK);
        let map = town();
        let tile = tile_size(area.size());
        let eye = self
            .avatars
            .get(&self.me)
            .map_or(pos2(map.spawn.0 as f32, map.spawn.1 as f32), |a| a.at(now));
        let camera = camera(
            eye,
            area.size() / tile,
            vec2(map.width as f32, map.height as f32),
        );
        let ppp = ui.ctx().pixels_per_point();
        // Tiles sit on whole screen pixels, or thin lines would show between them.
        let snap = |v: f32| (v * ppp).round() / ppp;
        let corner = |x: f32, y: f32| {
            pos2(
                snap(area.min.x + (x - camera.x) * tile),
                snap(area.min.y + (y - camera.y) * tile),
            )
        };
        let square = |x: f32, y: f32| Rect::from_min_max(corner(x, y), corner(x + 1.0, y + 1.0));

        let frame = (now.duration_since(self.started).as_millis() / 600 % 2) as usize;
        let (w, h) = (area.width() / tile, area.height() / tile);
        let xs = camera.x.floor() as i32..=(camera.x + w).ceil() as i32;
        let ys = camera.y.floor() as i32..=(camera.y + h).ceil() as i32;
        draw_ground(&painter, &self.tiles, square, (xs, ys), frame);

        // From back to front, with the own character in front of those on the same row.
        let mut order: Vec<(Pos2, &Avatar)> = self
            .avatars
            .values()
            .map(|a| (a.at(now) + aside(a, self.me), a))
            .collect();
        order.sort_by(|(p, a), (q, b)| {
            // More than the others are moved by `aside`.
            let own = |a: &Avatar| {
                if a.view.character_id == self.me {
                    0.1
                } else {
                    0.0
                }
            };
            (p.y + own(a)).total_cmp(&(q.y + own(b)))
        });
        let pointer = response
            .interact_pointer_pos()
            .filter(|_| response.clicked());
        let mut clicked = pointer.map(|_| None);
        let base = |(x, y): (i32, i32)| square(x as f32, y as f32);
        let crystals = self.crystals.standing().into_iter();
        let mut standing: Vec<Standing> = crystals
            .map(|(place, i)| Standing::Crystal(place, i))
            .chain(self.entities.iter().map(Standing::Entity))
            .collect();
        standing.sort_by_key(|s| s.tile().1);
        let draw_standing = |s: Standing| match s {
            Standing::Crystal(place, i) => self.crystals.draw(&painter, i, base(place)),
            Standing::Entity(e) => self.art.draw(&painter, &self.tiles, base((e.x, e.y)), e),
        };
        let mut standing = standing.into_iter().peekable();
        for (at, a) in &order {
            // Players behind something are hidden by it, those in front of it are not.
            while let Some(s) = standing.next_if(|s| (s.tile().1 as f32) < at.y) {
                draw_standing(s);
            }
            // Feet stand in the middle of the tile, so the head reaches into the one above.
            let mut body = square(at.x, at.y).translate(vec2(0.0, -tile * 0.25));
            self.tiles.draw_shadow(&painter, body);
            let id = a.view.character_id;
            // Those in front are drawn, and therefore found, last.
            if id != self.me && pointer.is_some_and(|p| body.contains(p)) {
                clicked = Some(Some(id));
            }
            if selected == Some(id) {
                painter.rect_stroke(body, 6.0, (2.0, theme::GOLD), egui::StrokeKind::Outside);
            }
            if a.view.training.is_some() {
                // Working: bob up and down, each player in a rhythm of their own.
                let beat = now.duration_since(self.started).as_millis() as i64 / 220;
                if (beat + a.view.character_id) % 2 == 0 {
                    body = body.translate(vec2(0.0, -tile / 16.0));
                }
            }
            self.sheets
                .entry(a.view.character_id)
                .or_insert_with(|| CharacterSheet::new(ui.ctx(), a.view.character_id))
                .draw(&painter, body, a.view.dir, a.phase(now));
        }
        standing.for_each(draw_standing);
        self.crystals
            .draw_sparks(&painter, |p| corner(p.x, p.y), tile);
        for e in &self.entities {
            EntityArt::draw_tag(&painter, base((e.x, e.y)), e);
        }
        self.marked = None;
        for (at, a) in &order {
            // The name can come a moment after the player.
            let Some(name) = self.names.get(&a.view.character_id) else {
                continue;
            };
            let colour = if a.view.character_id == self.me {
                theme::GOLD
            } else {
                Color32::WHITE
            };
            let place = square(at.x, at.y);
            let top = place.center_top() - vec2(0.0, tile * 0.3);
            let tag = label(&painter, top, name, 13.0, colour);
            if selected == Some(a.view.character_id) {
                self.marked = Some(place.with_min_y(tag.min.y));
            }
        }
        for (place, i) in self.crystals.standing() {
            self.crystals.draw_label(&painter, i, base(place));
        }
        self.said.retain(|_, (t, _)| t.elapsed() < BUBBLE_TIME);
        for (at, a) in &order {
            if let Some((_, text)) = self.said.get(&a.view.character_id) {
                let above = square(at.x, at.y).center_top() - vec2(0.0, tile * 0.3 + 20.0);
                bubble(&painter, above, text);
            }
        }
        self.answers.retain(|_, (t, _)| t.elapsed() < BUBBLE_TIME);
        for e in &self.entities {
            if let Some((_, text)) = self.answers.get(&e.entity_id) {
                let above = base((e.x, e.y)).center_top() - vec2(0.0, tile * 0.3 + 20.0);
                bubble(&painter, above, text);
            }
        }
        self.floats.retain(|(t, _)| t.elapsed() < FLOAT_TIME);
        if let Some(me) = self.avatars.get(&self.me) {
            let at = me.at(now);
            let place = square(at.x, at.y);
            if let Some(text) = prompt(&me.view, &self.entities) {
                let below = place.center_bottom() + vec2(0.0, tile * 0.6);
                label(&painter, below, &text, 15.0, theme::GOLD);
            }
            let first = self.floated - self.floats.len();
            for (i, (since, text)) in self.floats.iter().enumerate() {
                if *since > now {
                    break;
                }
                let t = since.elapsed().as_secs_f32() / FLOAT_TIME.as_secs_f32();
                // One alone rises straight up; in a rush they fan out.
                let fan = [0.0, -1.6, 1.6, -0.8, 0.8][(first + i) % 5];
                let fan = if self.floats.len() > 1 { fan } else { 0.0 };
                let above = place.center_top() + vec2(fan, -0.8 - 2.4 * t) * tile;
                label(&painter, above, text, 15.0, theme::GREEN);
            }
        }
        ui.ctx().request_repaint();
        clicked
    }
}

/// How large a tile is drawn: whole multiples of 16 keep the pixels square, and about 19 tiles fit
/// across. Never so small that more than [`VIEW`] would be shown.
///
/// **Inputs:** `area` – size of the space in points. **Output:** the size in points.
fn tile_size(area: Vec2) -> f32 {
    let least = |space: f32, tiles: i32| (space / tiles as f32 / 16.0).ceil();
    let steps = (area.x / 19.0 / 16.0).round();
    16.0 * steps
        .max(least(area.x, VIEW.0))
        .max(least(area.y, VIEW.1))
        .max(2.0)
}

/// Draws the ground of the town.
///
/// **Inputs:** `painter`, `tiles`; `square` – turns a tile into its space on the screen; `xs`, `ys` –
/// the tiles to draw; `frame` – 0 or 1 for the water. **Output:** none.
pub fn draw_ground(
    painter: &egui::Painter,
    tiles: &TileSet,
    square: impl Fn(f32, f32) -> Rect,
    (xs, ys): (RangeInclusive<i32>, RangeInclusive<i32>),
    frame: usize,
) {
    let map = town();
    for y in ys {
        for x in xs.clone() {
            let rect = square(x as f32, y as f32);
            let kind = map.tile(x, y);
            tiles.draw(painter, rect, kind, (x, y), frame);
            // Where the ground changes, a thin edge separates the two.
            let edge = match kind {
                Tile::Water => Some((0.14, Color32::from_rgb(0xDC, 0xC4, 0x8C))),
                Tile::Path => Some((0.07, Color32::from_rgb(0x8F, 0x8A, 0x4A))),
                _ => None,
            };
            if let Some((width, colour)) = edge {
                for d in Dir::ALL {
                    let (dx, dy) = d.delta();
                    if differs(kind, map.tile(x + dx, y + dy)) {
                        painter.rect_filled(side(rect, d, rect.width() * width), 0.0, colour);
                    }
                }
            }
        }
    }
}

/// Whether the ground changes between two neighbouring tiles.
///
/// **Inputs:** `kind` – path or water; `next` – its neighbour. **Output:** `true` for an edge.
fn differs(kind: Tile, next: Tile) -> bool {
    match kind {
        Tile::Water => next != Tile::Water,
        // Doors, pedestals and training tiles stand on the path themselves.
        _ => matches!(
            next,
            Tile::Grass | Tile::TallGrass | Tile::Flowers | Tile::Tree | Tile::Rock | Tile::Fence
        ),
    }
}

/// A strip along one side of a tile. **Inputs:** `rect`, `d` – side, `width`. **Output:** the strip.
fn side(rect: Rect, d: Dir, width: f32) -> Rect {
    match d {
        Dir::Up => rect.with_max_y(rect.min.y + width),
        Dir::Down => rect.with_min_y(rect.max.y - width),
        Dir::Left => rect.with_max_x(rect.min.x + width),
        Dir::Right => rect.with_min_x(rect.max.x - width),
    }
}

/// Everybody but the own player is drawn slightly off the middle of the tile, always the same way,
/// so that players on one tile don't hide each other completely.
///
/// **Inputs:** `a`; `me` – the own character. **Output:** the offset in tiles.
fn aside(a: &Avatar, me: i64) -> Vec2 {
    let id = a.view.character_id;
    if id == me {
        return Vec2::ZERO;
    }
    vec2((id % 5 - 2) as f32 * 0.11, (id / 5 % 3 - 1) as f32 * 0.09)
}

/// Where the top left corner of the screen is on the map: the player in the middle, but never
/// further out than the edge of the map.
///
/// **Inputs:** `eye` – the player's tile; `view` – screen size in tiles; `map` – map size.
/// **Output:** the corner, in tiles.
fn camera(eye: Pos2, view: Vec2, map: Vec2) -> Pos2 {
    let axis = |eye: f32, view: f32, map: f32| {
        if view >= map {
            (map - view) / 2.0
        } else {
            (eye + 0.5 - view / 2.0).clamp(0.0, map - view)
        }
    };
    pos2(axis(eye.x, view.x, map.x), axis(eye.y, view.y, map.y))
}

/// Draws a speech bubble. **Inputs:** `painter`; `tip` – where it points; `text`. **Output:** none.
fn bubble(painter: &egui::Painter, tip: Pos2, text: &str) {
    let ink = Color32::from_rgb(0x22, 0x20, 0x2C);
    let paper = Color32::from_rgb(0xFB, 0xFA, 0xF2);
    let galley = painter.layout(text.to_string(), FontId::proportional(14.0), ink, 190.0);
    let bottom = tip - vec2(0.0, 7.0);
    let text_rect = Align2::CENTER_BOTTOM.anchor_size(bottom - vec2(0.0, 5.0), galley.size());
    let rect = text_rect.expand2(vec2(8.0, 5.0));
    painter.rect(rect, 6.0, paper, (1.5, ink), egui::StrokeKind::Outside);
    let (l, r) = (bottom - vec2(5.0, 0.5), bottom + vec2(5.0, -0.5));
    painter.add(egui::Shape::convex_polygon(
        vec![l, r, tip],
        paper,
        (0.0, ink),
    ));
    painter.line_segment([l, tip], (1.5, ink));
    painter.line_segment([r, tip], (1.5, ink));
    painter.galley(text_rect.min, galley, ink);
}

/// Writes text with a dark plate behind it, so it is readable on any tile.
///
/// **Inputs:** `painter`; `bottom` – centre of the text's lower edge; `text`; `size`; `colour`.
/// **Output:** the space used.
pub fn label(
    painter: &egui::Painter,
    bottom: Pos2,
    text: &str,
    size: f32,
    colour: Color32,
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(size), colour);
    let rect = Align2::CENTER_BOTTOM.anchor_size(bottom, galley.size());
    painter.rect_filled(
        rect.expand2(vec2(4.0, 1.0)),
        4.0,
        Color32::from_black_alpha(150),
    );
    painter.galley(rect.min, galley, colour);
    rect
}

#[cfg(test)]
mod tests {
    use common::map::Sight;

    use super::*;

    /// A player view. **Inputs:** `x`, `y`. **Output:** character 1 there.
    fn view(x: i32, y: i32) -> PlayerView {
        PlayerView {
            character_id: 1,
            x,
            y,
            dir: Dir::Right,
            training: None,
        }
    }

    /// The prompt appears only on training tiles and says what E does there.
    #[test]
    fn prompt_names_the_skill() {
        let (x, y) = town().training_tile(5).unwrap();
        let mut me = view(x, y);
        assert_eq!(prompt(&me, &[]).unwrap(), "E  Train Mining");
        me.training = Some(5);
        assert_eq!(prompt(&me, &[]).unwrap(), "E  Stop training Mining");
        assert_eq!(prompt(&view(x, y + 1), &[]), None);
    }

    /// Facing an NPC, E talks to it; a monster has nothing to say. Training goes first.
    #[test]
    fn prompt_names_the_npc_in_front() {
        let mut elder = EntityView {
            entity_id: 9,
            template_id: 6,
            name: "Elder Maren".into(),
            x: 21,
            y: 16,
            level: 1,
        };
        let mut me = view(20, 16); // facing right
        let text = |me: &PlayerView, e: &EntityView| prompt(me, std::slice::from_ref(e));
        assert_eq!(text(&me, &elder).unwrap(), "E  Talk to Elder Maren");
        me.training = Some(7);
        assert_eq!(text(&me, &elder), None);
        (me.training, me.dir) = (None, Dir::Left);
        assert_eq!(text(&me, &elder), None, "looking away");
        me.dir = Dir::Right;
        elder.template_id = 1;
        assert_eq!(text(&me, &elder), None, "a wolf");
    }

    /// Bubbles cut long messages by characters, not bytes.
    #[test]
    fn bubbles_are_short() {
        assert_eq!(bubble_text("give me money"), "give me money");
        assert_eq!(
            bubble_text(&"é".repeat(200)).chars().count(),
            BUBBLE_CHARS + 1
        );
    }

    /// The latest key wins, releasing it returns to the one before, and nothing is sent twice.
    #[test]
    fn latest_key_wins() {
        let mut k = WalkKeys::default();
        assert_eq!(k.update(&[Dir::Up], &[Dir::Up]), [Some(Dir::Up)]);
        assert_eq!(k.update(&[], &[Dir::Up]), []);
        let both = [Dir::Up, Dir::Left];
        assert_eq!(k.update(&[Dir::Left], &both), [Some(Dir::Left)]);
        assert_eq!(k.update(&[], &[Dir::Up]), [Some(Dir::Up)]);
        assert_eq!(k.update(&[], &[]), [None]);
        assert_eq!(k.update(&[], &[]), []);
    }

    /// A key that went down and up between two frames is still a tap.
    #[test]
    fn short_taps_count() {
        let mut k = WalkKeys::default();
        assert_eq!(k.update(&[Dir::Down], &[]), [Some(Dir::Down), None]);
    }

    /// After a reconnect a key that is still held is sent again.
    #[test]
    fn held_keys_are_sent_again_after_a_reconnect() {
        let mut k = WalkKeys::default();
        k.update(&[Dir::Up], &[Dir::Up]);
        k.reset();
        assert_eq!(k.update(&[], &[Dir::Up]), [Some(Dir::Up)]);
    }

    /// An update. **Inputs:** `players`, `gone`. **Output:** the update.
    fn news(players: Vec<PlayerView>, gone: Vec<i64>) -> Update {
        Update {
            tick: 1,
            players,
            gone,
        }
    }

    /// Players glide from tile to tile, and jump when they are suddenly somewhere else. Those an
    /// update doesn't mention stay as they are.
    #[test]
    fn players_glide_between_tiles() {
        let ctx = egui::Context::default();
        let mut w = WorldView::new(&ctx, 1);
        let t0 = Instant::now();
        w.update(news(vec![view(5, 5)], vec![]), t0);
        assert_eq!(w.avatars[&1].at(t0), pos2(5.0, 5.0));
        w.update(news(vec![view(6, 5)], vec![]), t0);
        assert_eq!(w.avatars[&1].at(t0), pos2(5.0, 5.0));
        // The same again, because the confirmation got lost, doesn't start the step again.
        w.update(news(vec![view(6, 5)], vec![]), t0 + STEP / 4);
        assert!((w.avatars[&1].at(t0 + STEP / 2).x - 5.5).abs() < 0.01);
        assert_ne!(w.avatars[&1].phase(t0 + STEP / 4), 0, "legs move");
        assert_eq!(w.avatars[&1].at(t0 + STEP), pos2(6.0, 5.0));
        assert_eq!(w.avatars[&1].phase(t0 + STEP), 0, "standing again");
        w.update(news(vec![view(20, 5)], vec![]), t0 + STEP);
        assert_eq!(w.avatars[&1].at(t0 + STEP), pos2(20.0, 5.0));
        w.update(news(vec![], vec![7]), t0 + STEP);
        assert!(w.avatars.contains_key(&1), "not mentioned, still there");
        w.update(news(vec![], vec![1]), t0 + STEP);
        assert!(w.avatars.is_empty());
    }

    /// Names, the number of players and who is here come from the list of names, also for players
    /// who are not on the screen. After a reconnect everything is told again.
    #[test]
    fn names_are_kept_apart_from_positions() {
        let person = |character_id, name: &str| Person {
            character_id,
            name: name.into(),
        };
        let mut w = WorldView::new(&egui::Context::default(), 1);
        w.meet(vec![person(1, "Aria"), person(2, "Kelvorn")], vec![]);
        w.update(news(vec![view(5, 5)], vec![]), Instant::now());
        assert_eq!((w.population(), w.name_of(2).as_str()), (2, "Kelvorn"));
        assert!(w.is_here(2));
        w.meet(vec![person(3, "Luna")], vec![2]);
        assert_eq!((w.population(), w.name_of(2).as_str()), (2, "someone"));
        assert!(!w.is_here(2));
        w.clear();
        assert_eq!((w.population(), w.avatars.len()), (0, 0));
    }

    /// Wherever a player stands and however large the window is, the server tells them about
    /// everybody the window can show, also while the camera is still on its way from the tile before.
    #[test]
    fn the_window_never_shows_more_than_the_server_tells() {
        let map = town();
        let size = vec2(map.width as f32, map.height as f32);
        for w in (300..4000).step_by(130) {
            for h in (200..2400).step_by(110) {
                let area = vec2(w as f32, h as f32);
                let view = area / tile_size(area);
                assert!(view.x <= VIEW.0 as f32 && view.y <= VIEW.1 as f32, "{view}");
                for x in 0..map.width {
                    for y in 0..map.height {
                        for behind in [
                            Vec2::ZERO,
                            vec2(-0.99, 0.0),
                            vec2(0.99, 0.0),
                            vec2(0.0, -0.99),
                            vec2(0.0, 0.99),
                        ] {
                            let corner = camera(pos2(x as f32, y as f32) + behind, view, size);
                            let far = corner + view;
                            let last = |v: f32, max: i32| (v.ceil() as i32 - 1).min(max - 1);
                            for at in [
                                (corner.x.floor() as i32, corner.y.floor() as i32),
                                (last(far.x, map.width), last(far.y, map.height)),
                            ] {
                                let at = (at.0.max(0), at.1.max(0));
                                assert!(
                                    map.sees((x, y), at, Sight::Beyond(1)),
                                    "{area} at {x},{y}{behind}: {at:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// Windows of ordinary shape look as before; only tall ones zoom in.
    #[test]
    fn tiles_keep_their_size_in_ordinary_windows() {
        for (w, h, tile) in [
            (900.0, 740.0, 48.0),
            (1060.0, 770.0, 48.0),
            (1540.0, 1040.0, 80.0),
        ] {
            assert_eq!(tile_size(vec2(w, h)), tile, "{w} x {h}");
        }
        assert_eq!(tile_size(vec2(700.0, 1300.0)), 80.0);
    }

    /// The camera follows the player and stops at the edges of the map.
    #[test]
    fn camera_stays_on_the_map() {
        let (view, map) = (vec2(16.0, 12.0), vec2(40.0, 28.0));
        assert_eq!(camera(pos2(20.0, 14.0), view, map), pos2(12.5, 8.5));
        assert_eq!(camera(pos2(1.0, 1.0), view, map), pos2(0.0, 0.0));
        assert_eq!(camera(pos2(39.0, 27.0), view, map), pos2(24.0, 16.0));
        assert_eq!(
            camera(pos2(3.0, 3.0), vec2(50.0, 30.0), map),
            pos2(-5.0, -1.0)
        );
    }
}
