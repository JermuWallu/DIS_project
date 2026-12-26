//! The realm's three databases as crystals in the town square, for admins (Part 1 Table 1: only
//! admins see the database cluster status).
//!
//! Each stands on its own pedestal: the configured primary, standby and replica. The server sends
//! their state over the world connection, from the same check as the admin console, and only to
//! admins. This module draws it and decides nothing.

use std::time::Instant;

use common::api::{ClusterGroup, NodeHealth, NodeStatus};
use common::map::town;
use common::world_msg::{SaveKind, SaveState};
use eframe::egui::{
    self, Align2, Color32, ColorImage, Key, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2,
};

use crate::sparks::Sparks;
use crate::theme;
use crate::world_view::label;

/// The key that shows or hides the crystals and sparks.
pub const CRYSTAL_KEY: Key = Key::C;

/// Size of a crystal in pixels of the town's art (a tile is 16).
const WIDTH: usize = 19;
const HEIGHT: usize = 32;

/// Colour of a node that isn't working.
const DEAD: Color32 = Color32::from_rgb(0x5A, 0x5E, 0x6C);

/// Colour of a node whose data is getting old.
const OLD: Color32 = Color32::from_rgb(0x9A, 0x9C, 0xA6);

/// Colour of the standby: like the primary, because it has the same data, but paler.
const STANDBY: Color32 = Color32::from_rgb(0xF4, 0xE6, 0xC4);

/// How a crystal looks and what is written above it.
#[derive(Debug, PartialEq)]
struct Look {
    colour: Color32,
    /// Shines and floats; otherwise it lies on its pedestal.
    alive: bool,
    broken: bool,
    title: &'static str,
    state: String,
}

/// Decides how a node looks.
///
/// **Inputs:** `group` – the realm; `node` – one of its nodes. **Output:** the look.
fn look(group: &ClusterGroup, node: &NodeStatus) -> Look {
    let (title, own) = match node.role.as_str() {
        "primary" => ("PRIMARY", theme::GOLD),
        "standby" => ("STANDBY", STANDBY),
        "replica" => ("REPLICA", theme::BADGE),
        _ => ("OLD PRIMARY", theme::GOLD),
    };
    let health = group.health(node);
    let (colour, state) = match health {
        NodeHealth::Healthy if node.role == "primary" => (own, "healthy".into()),
        NodeHealth::Healthy if node.sync_state.as_deref() == Some("sync") => {
            (own, "in sync".into())
        }
        NodeHealth::Healthy => match node.lag_ms {
            Some(ms) if ms >= 1000 => (own, format!("{:.1} s behind", ms as f64 / 1000.0)),
            Some(ms) if ms > 0 => (own, format!("{ms} ms behind")),
            _ => (own, "up to date".into()),
        },
        NodeHealth::Promoted => (own, "promoted".into()),
        NodeHealth::Waiting => (own, "no primary".into()),
        NodeHealth::Down => (DEAD, "down".into()),
        NodeHealth::OutOfDate => (OLD, "out of date".into()),
    };
    Look {
        colour,
        alive: matches!(health, NodeHealth::Healthy | NodeHealth::Promoted),
        broken: health == NodeHealth::Down,
        title,
        state,
    }
}

/// Paints a crystal in shades of grey, to be tinted when drawn.
///
/// **Inputs:** `broken` – with a crack through it. **Output:** the picture.
fn picture(broken: bool) -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; WIDTH * HEIGHT];
    let (middle, half) = (WIDTH as i32 / 2, WIDTH as f32 / 2.0);
    // A long top and a short tip at the bottom, with straight sides in between.
    let (shoulder, waist) = (HEIGHT as f32 * 0.30, HEIGHT as f32 * 0.70);
    for y in 0..HEIGHT {
        let v = y as f32 + 0.5;
        let share = if v < shoulder {
            v / shoulder
        } else if v > waist {
            (HEIGHT as f32 - v) / (HEIGHT as f32 - waist)
        } else {
            1.0
        };
        let reach = (half * share).round() as i32;
        for x in -reach..=reach {
            if x.abs() > middle {
                continue;
            }
            let part = x as f32 / reach.max(1) as f32;
            let shade = if x.abs() == reach || x.abs() == middle || y == 0 || y == HEIGHT - 1 {
                48
            } else if part < -0.35 {
                205
            } else if part < 0.35 {
                // The front face, with a highlight in its upper left.
                if v < shoulder { 255 } else { 235 }
            } else {
                150
            };
            // The edge between crown and body.
            let shade = if (y as f32 - shoulder).abs() < 0.5 && x.abs() < reach {
                shade.min(185)
            } else {
                shade
            };
            pixels[y * WIDTH + (middle + x) as usize] = Color32::from_gray(shade);
        }
    }
    if broken {
        // A jagged crack from top to bottom.
        for y in 2..HEIGHT - 2 {
            let zigzag = [0, 1, 2, 3, 2, 1, 0, -1, -2, -1][y % 10];
            for x in [zigzag, zigzag + 1] {
                pixels[y * WIDTH + (middle + x) as usize] = Color32::from_gray(20);
            }
        }
    }
    ColorImage::new([WIDTH, HEIGHT], pixels)
}

/// The three crystals.
pub struct Crystals {
    whole: TextureHandle,
    broken: TextureHandle,
    /// The realm's databases as the server last described them; `None` for everybody but admins.
    realm: Option<ClusterGroup>,
    hidden: bool,
    started: Instant,
    sparks: Sparks,
}

impl Crystals {
    /// Prepares the pictures; nothing is shown until the server sends the databases' state.
    ///
    /// **Inputs:** `ctx`. **Output:** the crystals.
    pub fn new(ctx: &egui::Context) -> Crystals {
        let load = |name, broken| ctx.load_texture(name, picture(broken), TextureOptions::NEAREST);
        Crystals {
            whole: load("crystal", false),
            broken: load("broken crystal", true),
            realm: None,
            hidden: false,
            started: Instant::now(),
            sparks: Sparks::default(),
        }
    }

    /// Takes over the state the server sent. **Inputs:** `realm`; `None` forgets it (the next
    /// connection may be without admin rights). **Output:** none.
    pub fn update(&mut self, realm: Option<ClusterGroup>) {
        if realm.is_none() {
            self.sparks = Sparks::default();
        }
        self.realm = realm;
    }

    /// Takes over news about a save.
    ///
    /// **Inputs:** `id` – of the save; `from` – where the player stands, in tiles; `state`.
    /// **Output:** none.
    pub fn save(&mut self, id: u64, from: Option<Pos2>, state: &SaveState) {
        let Some(realm) = &self.realm else { return };
        let find = |f: &dyn Fn(&NodeStatus) -> bool| realm.nodes.iter().position(f);
        let primary = find(&|n| n.role == "primary").unwrap_or(0);
        let crystal = |name: &str| find(&|n| n.service == name);
        let now = Instant::now();
        self.sparks.save(id, from, state, primary, crystal, now);
    }

    /// Remembers how the player's own save went. **Inputs:** `kind`, `state`. **Output:** none.
    pub fn remember_own(&mut self, kind: SaveKind, state: &SaveState) {
        self.sparks.remember_own(kind, state);
    }

    /// What to add to the text above the player after a save of their own.
    ///
    /// **Inputs:** `kind`. **Output:** the nodes that confirmed it and the time it took; empty
    /// if the crystals are hidden or this isn't an admin.
    pub fn describe_own(&mut self, kind: SaveKind) -> String {
        let text = self.sparks.take_own(kind);
        text.filter(|_| !self.hidden).unwrap_or_default()
    }

    /// Draws the sparks between players and crystals.
    ///
    /// **Inputs:** `painter`; `screen` – turns tiles into a place on screen; `tile` – its size
    /// there. **Output:** none.
    pub fn draw_sparks(
        &mut self,
        painter: &egui::Painter,
        screen: impl Fn(Pos2) -> Pos2,
        tile: f32,
    ) {
        let now = Instant::now();
        self.sparks.advance(now);
        if !self.hidden {
            // The middle of a crystal above its pedestal.
            let middle = (7.0 - 2.0 - HEIGHT as f32 / 2.0) / 16.0;
            let centre: Vec<Pos2> = town()
                .pedestals
                .iter()
                .map(|(x, y)| pos2(*x as f32 + 0.5, *y as f32 + middle))
                .collect();
            self.sparks.draw(painter, &centre, screen, tile, now);
        }
    }

    /// Whether this player may see the databases. **Inputs:** `self`. **Output:** `true` for admins.
    pub fn allowed(&self) -> bool {
        self.realm.is_some()
    }

    /// Shows or hides the crystals. **Inputs:** `self`. **Output:** none.
    pub fn toggle(&mut self) {
        self.hidden = !self.hidden;
    }

    /// The crystals to draw: pedestal and node.
    ///
    /// **Inputs:** `self`. **Output:** none if hidden or not allowed.
    pub fn standing(&self) -> Vec<((i32, i32), usize)> {
        let nodes = self.realm.as_ref().map_or(0, |r| r.nodes.len());
        let shown = if self.hidden { 0 } else { nodes };
        let places = town().pedestals.iter().copied().zip(0..);
        places.take(shown).collect()
    }

    /// Where a crystal is on screen now: just above its pedestal, floating a little if it works.
    ///
    /// **Inputs:** `base` – the pedestal's tile on screen; `alive`; `index` – each has its own
    /// rhythm. **Output:** the rectangle.
    fn place(&self, base: Rect, alive: bool, index: usize) -> Rect {
        let px = base.width() / 16.0;
        let size = vec2(WIDTH as f32, HEIGHT as f32) * px;
        let t = self.started.elapsed().as_secs_f32() * 1.6 + index as f32 * 2.1;
        let rise = if alive {
            (2.0 + t.sin() * 1.5).round()
        } else {
            0.0
        };
        let foot = pos2(base.center().x, base.min.y + (7.0 - rise) * px);
        Rect::from_min_size(foot - vec2((size.x / 2.0 / px).round() * px, size.y), size)
    }

    /// Draws one crystal.
    ///
    /// **Inputs:** `painter`; `index` – of the node; `base` – the pedestal's tile on screen.
    /// **Output:** none.
    pub fn draw(&self, painter: &egui::Painter, index: usize, base: Rect) {
        let Some((realm, node)) = self.node(index) else {
            return;
        };
        let look = look(realm, node);
        let rect = self.place(base, look.alive, index);
        if look.alive {
            let pulse = (self.started.elapsed().as_secs_f32() * 2.0).sin() * 0.5 + 0.5;
            let pulse = pulse + 4.0 * self.sparks.flash(index, Instant::now());
            for (size, strength) in [(1.05, 0.10), (0.85, 0.12), (0.65, 0.14)] {
                let glow = look.colour.gamma_multiply(strength + 0.05 * pulse);
                painter.circle_filled(rect.center(), rect.height() * size / 2.0, glow);
            }
        }
        let picture = if look.broken {
            &self.broken
        } else {
            &self.whole
        };
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        painter.image(picture.id(), rect, uv, look.colour);
    }

    /// Writes what a crystal is above it. Done after everything else, so nobody hides it.
    ///
    /// **Inputs:** `painter`, `index`, `base` – as for [`Crystals::draw`]. **Output:** none.
    pub fn draw_label(&self, painter: &egui::Painter, index: usize, base: Rect) {
        let Some((realm, node)) = self.node(index) else {
            return;
        };
        let look = look(realm, node);
        // The highest the crystal floats, so that the text stands still.
        let top = base.center().x;
        let above = base.min.y - (HEIGHT as f32 - 7.0 + 4.5) * base.width() / 16.0;
        let mut state = format!("{}: {}", node.service, look.state);
        let waiting = self.sparks.waiting(Instant::now());
        if node.role == "primary" && waiting > 0 {
            state += &format!(" · {waiting} saves waiting");
        }
        let colour = match (look.alive, look.broken) {
            (true, _) => Color32::WHITE,
            (_, true) => theme::RED,
            _ => theme::AMBER,
        };
        let used = label(painter, pos2(top, above), &state, 14.0, colour);
        let title = Align2::CENTER_BOTTOM.pos_in_rect(&used) - vec2(0.0, used.height() + 1.0);
        let colour = if look.broken { OLD } else { look.colour };
        label(painter, title, look.title, 17.0, colour);
    }

    /// A node and its realm. **Inputs:** `index`. **Output:** `None` if the server sent no state.
    fn node(&self, index: usize) -> Option<(&ClusterGroup, &NodeStatus)> {
        let realm = self.realm.as_ref()?;
        Some((realm, realm.nodes.get(index)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node. **Inputs:** `role`, `up`, `sync`, `lag_ms`. **Output:** its status.
    fn node(role: &str, up: bool, sync: Option<&str>, lag_ms: Option<i64>) -> NodeStatus {
        NodeStatus {
            service: "silverpine-x".into(),
            role: role.into(),
            up,
            sync_state: sync.map(Into::into),
            lag_ms,
            lag_bytes: None,
        }
    }

    /// A realm. **Inputs:** `status`, `nodes`. **Output:** its group.
    fn realm(status: &str, nodes: Vec<NodeStatus>) -> ClusterGroup {
        ClusterGroup {
            name: "silverpine".into(),
            status: status.into(),
            nodes,
        }
    }

    /// The words above the crystals say what happened to each node.
    #[test]
    fn labels_tell_the_story_of_a_failover() {
        let told = |g: &ClusterGroup| -> Vec<(String, bool, bool)> {
            g.nodes
                .iter()
                .map(|n| look(g, n))
                .map(|l| (format!("{}: {}", l.title, l.state), l.alive, l.broken))
                .collect()
        };
        let healthy = realm(
            "healthy",
            vec![
                node("primary", true, None, None),
                node("standby", true, Some("sync"), Some(0)),
                node("replica", true, Some("async"), Some(7)),
            ],
        );
        assert_eq!(
            told(&healthy),
            [
                ("PRIMARY: healthy".into(), true, false),
                ("STANDBY: in sync".into(), true, false),
                ("REPLICA: 7 ms behind".into(), true, false),
            ]
        );
        let after = realm(
            "failover",
            vec![
                node("failed primary", false, None, None),
                node("primary", true, None, None),
                node("replica", true, None, None),
            ],
        );
        assert_eq!(
            told(&after),
            [
                ("OLD PRIMARY: down".into(), false, true),
                ("PRIMARY: promoted".into(), true, false),
                ("REPLICA: out of date".into(), false, false),
            ]
        );
    }

    /// Without the server's state (everybody but admins) there is nothing to draw, and the key
    /// only hides what is there.
    #[test]
    fn shown_only_with_state_from_the_server() {
        let mut c = Crystals::new(&egui::Context::default());
        assert!(!c.allowed());
        assert!(c.standing().is_empty());
        c.toggle();
        c.toggle();
        assert!(c.standing().is_empty());
        let nodes = ["primary", "standby", "replica"].map(|r| node(r, true, None, None));
        c.update(Some(realm("healthy", nodes.into())));
        assert_eq!(c.standing().len(), 3);
        c.toggle();
        assert!(c.allowed() && c.standing().is_empty(), "hidden");
        c.update(None);
        c.toggle();
        assert!(!c.allowed() && c.standing().is_empty());
    }

    /// The crystal is drawn symmetrically, and the broken one differs.
    #[test]
    fn crystal_art_is_symmetric() {
        let p = picture(false);
        for row in p.pixels().chunks(WIDTH) {
            for x in 0..WIDTH {
                assert_eq!(row[x].a(), row[WIDTH - 1 - x].a());
            }
        }
        assert_ne!(p.pixels(), picture(true).pixels());
    }
}
