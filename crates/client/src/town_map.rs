//! The whole town on one map, for the world editor: admins see everything that stands there, click
//! on tiles and entities, and drag entities to other tiles. It only reports what was done; the
//! screen asks the server.

use std::time::Instant;

use common::map::town;
use common::world_msg::EntityView;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::entities::{EntityArt, kind};
use crate::sprites::TileSet;
use crate::theme;
use crate::world_view::{draw_ground, label};

/// What the admin did on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapAction {
    /// Clicked on an entity.
    Pick(i64),
    /// Clicked on a tile where nothing stands.
    Tile((i32, i32)),
    /// Dropped an entity on another tile.
    Move(i64, (i32, i32)),
}

/// What is marked on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Nothing,
    Entity(i64),
    Tile((i32, i32)),
}

/// The map widget.
pub struct TownMap {
    tiles: TileSet,
    art: EntityArt,
    started: Instant,
    /// The entity that is being dragged.
    dragged: Option<i64>,
    /// Where the map was drawn last.
    area: Rect,
}

/// The tile under a point.
///
/// **Inputs:** `area` – the map on the screen; `at`. **Output:** the tile, or `None` outside.
fn tile_at(area: Rect, at: Pos2) -> Option<(i32, i32)> {
    let side = area.width() / town().width as f32;
    let tile = ((at - area.min) / side).floor();
    area.contains(at).then_some((tile.x as i32, tile.y as i32))
}

/// A tile on the screen. **Inputs:** `area` – the map; `x`, `y`. **Output:** its space.
fn square(area: Rect, (x, y): (i32, i32)) -> Rect {
    let side = area.width() / town().width as f32;
    let corner = area.min + vec2(x as f32, y as f32) * side;
    Rect::from_min_size(corner, Vec2::splat(side))
}

impl TownMap {
    /// Creates the widget. **Inputs:** `ctx`. **Output:** the map.
    pub fn new(ctx: &egui::Context) -> TownMap {
        TownMap {
            tiles: TileSet::new(ctx),
            art: EntityArt::new(ctx),
            started: Instant::now(),
            dragged: None,
            area: Rect::ZERO,
        }
    }

    /// Draws the map and handles the pointer.
    ///
    /// **Inputs:** `ui`; `side` – of a tile, in points; `entities` – what stands there; `mark` – what
    /// to highlight. **Output:** what the admin did, if anything.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        side: f32,
        entities: &[EntityView],
        mark: Mark,
    ) -> Option<MapAction> {
        self.art.prepare(ui.ctx(), entities);
        let (width, height) = (town().width, town().height);
        let size = vec2(width as f32, height as f32) * side;
        let (area, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.area = area;
        let painter = ui.painter_at(area);
        let frame = (self.started.elapsed().as_millis() / 600 % 2) as usize;
        let whole = (0..=width - 1, 0..=height - 1);
        let on_screen = |x: f32, y: f32| {
            let corner = area.min + vec2(x, y) * side;
            Rect::from_min_size(corner, Vec2::splat(side))
        };
        draw_ground(&painter, &self.tiles, on_screen, whole, frame);

        let pointer = response
            .interact_pointer_pos()
            .or_else(|| response.hover_pos());
        let under = pointer.and_then(|p| tile_at(area, p));
        let standing = |tile: (i32, i32)| entities.iter().find(|e| (e.x, e.y) == tile);
        if response.drag_started() {
            // The pointer has moved a little since the button went down.
            let from = ui.input(|i| i.pointer.press_origin());
            let tile = from.and_then(|p| tile_at(area, p));
            self.dragged = tile.and_then(standing).map(|e| e.entity_id);
        }

        let mut order: Vec<&EntityView> = entities.iter().collect();
        order.sort_by_key(|e| e.y);
        for e in &order {
            let mut place = square(area, (e.x, e.y));
            if self.dragged == Some(e.entity_id)
                && let Some(p) = pointer
            {
                place = Rect::from_center_size(p, place.size());
            }
            self.art.draw(&painter, &self.tiles, place, e);
        }

        let outline = |tile, colour| {
            let stroke = Stroke::new(2.0, colour);
            painter.rect_stroke(square(area, tile), 2.0, stroke, StrokeKind::Outside);
        };
        let marked = match mark {
            Mark::Entity(id) => entities.iter().find(|e| e.entity_id == id),
            Mark::Tile(tile) => {
                outline(tile, theme::GOLD);
                None
            }
            Mark::Nothing => None,
        };
        if let Some(e) = marked {
            outline((e.x, e.y), theme::GOLD);
        }
        if let (Some(id), Some(tile)) = (self.dragged, under) {
            let free = standing(tile).is_none_or(|e| e.entity_id == id);
            let ok = free && town().can_build(tile.0, tile.1);
            outline(tile, if ok { theme::GREEN } else { theme::RED });
        }
        // Names only where they are asked for: all of them at once would hide the map.
        let hovered = under.and_then(standing);
        for e in hovered.into_iter().chain(marked) {
            if self.dragged != Some(e.entity_id) {
                name_tag(&painter, square(area, (e.x, e.y)), e);
            }
        }
        if ui.is_rect_visible(area) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        }

        if response.drag_stopped() {
            let id = self.dragged.take()?;
            let e = entities.iter().find(|e| e.entity_id == id)?;
            return under
                .filter(|tile| *tile != (e.x, e.y))
                .map(|tile| MapAction::Move(id, tile));
        }
        let tile = under.filter(|_| response.clicked())?;
        Some(match standing(tile) {
            Some(e) => MapAction::Pick(e.entity_id),
            None => MapAction::Tile(tile),
        })
    }

    /// Where a tile is on the screen. **Inputs:** `tile`. **Output:** its centre.
    #[cfg(test)]
    pub fn centre(&self, tile: (i32, i32)) -> Pos2 {
        square(self.area, tile).center()
    }
}

/// Writes the name of an entity above it. **Inputs:** `painter`, `tile`, `e`. **Output:** none.
fn name_tag(painter: &egui::Painter, tile: Rect, e: &EntityView) {
    let text = match kind(e) {
        "monster" => format!("{}  Lv {}", e.name, e.level),
        _ => e.name.clone(),
    };
    // Kept inside the map at its upper edge and at the sides.
    let half = text.chars().count() as f32 * 3.6 + 6.0;
    let clip = painter.clip_rect();
    let x = tile
        .center()
        .x
        .clamp(clip.left() + half, clip.right() - half);
    let y = (tile.top() - tile.height() * 0.5).max(clip.top() + 20.0);
    label(painter, pos2(x, y), &text, 13.0, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton};

    use super::*;
    use crate::ui_test::frame;

    /// A wolf. **Inputs:** `entity_id`; `x`, `y`. **Output:** the entity.
    fn wolf(entity_id: i64, (x, y): (i32, i32)) -> EntityView {
        EntityView {
            entity_id,
            template_id: 1,
            name: "Forest Wolf".into(),
            x,
            y,
            level: 5,
        }
    }

    /// Presses the button on one tile and releases it on another.
    ///
    /// **Inputs:** `from`, `to`. **Output:** what the map reports, with a wolf (id 7) on 10, 12.
    fn drag(from: (i32, i32), to: (i32, i32)) -> Vec<MapAction> {
        let ctx = egui::Context::default();
        let mut map = TownMap::new(&ctx);
        let entities = [wolf(7, (10, 12))];
        let mut done = Vec::new();
        let mut step = |map: &mut TownMap, events| {
            let mut draw = |ui: &mut egui::Ui| {
                done.extend(map.show(ui, 20.0, &entities, Mark::Nothing));
            };
            frame(&ctx, &mut draw, events);
        };
        step(&mut map, vec![]);
        step(&mut map, vec![]);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (a, b) = (map.centre(from), map.centre(to));
        step(&mut map, vec![Event::PointerMoved(a), button(a, true)]);
        step(&mut map, vec![Event::PointerMoved(a.lerp(b, 0.5))]);
        step(&mut map, vec![Event::PointerMoved(b)]);
        step(&mut map, vec![button(b, false)]);
        step(&mut map, vec![]);
        done
    }

    /// A click reports the entity or the free tile that was clicked.
    #[test]
    fn clicks_find_tiles_and_entities() {
        assert_eq!(drag((10, 12), (10, 12)), [MapAction::Pick(7)]);
        assert_eq!(drag((30, 5), (30, 5)), [MapAction::Tile((30, 5))]);
    }

    /// Dragging an entity moves it; dragging the ground does nothing.
    #[test]
    fn entities_can_be_dragged() {
        assert_eq!(drag((10, 12), (13, 9)), [MapAction::Move(7, (13, 9))]);
        assert_eq!(drag((20, 20), (25, 22)), []);
    }

    /// Every tile is found again from the middle of its square.
    #[test]
    fn tiles_and_places_match() {
        let area = Rect::from_min_size(pos2(8.0, 50.0), vec2(800.0, 560.0));
        for tile in [(0, 0), (39, 27), (20, 16)] {
            assert_eq!(tile_at(area, square(area, tile).center()), Some(tile));
        }
        assert_eq!(tile_at(area, pos2(5.0, 60.0)), None);
    }
}
