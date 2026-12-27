//! What stands in the town besides players: people, monsters, resources and objects. Pixel art drawn
//! in code like everything else (see [`crate::sprites`]), with name tags and health bars.

use std::collections::HashMap;

use common::map::Dir;
use common::static_data::entity_template;
use common::world_msg::EntityView;
use eframe::egui::{self, Color32, Rect, pos2, vec2};

use crate::sprites::{CharacterSheet, Sheet, Sprite, TileSet};
use crate::theme;
use crate::world_view::label;

/// The picture of a monster, resource or object.
struct Thing {
    template_id: i32,
    /// Size compared to a tile; it still blocks only one.
    scale: f32,
    /// Colour of each letter in `rows`, as `0xRRGGBB`; a dot is transparent.
    palette: &'static [(char, u32)],
    rows: [&'static str; 16],
}

/// All of them, in template order.
#[rustfmt::skip]
const THINGS: [Thing; 10] = [
    Thing {
        template_id: 1,
        scale: 1.1,
        palette: &[('o', 0x1E1B2A), ('g', 0x7D8494), ('d', 0x5B6172), ('w', 0xD5D9E0), ('e', 0xF2C94C)],
        rows: [
            "................",
            "................",
            "..o.o...........",
            ".ogogo..........",
            ".oggggo.......o.",
            "ogegggoooooo.ogo",
            "owggggggggggogdo",
            "owwggggggggggdo.",
            ".ooggggggggggo..",
            "...ogwwggggddo..",
            "...ogwwwwwgdo...",
            "...ogoooooggo...",
            "...ogo..ogodo...",
            "...ogo..ogodo...",
            "...owo..owowo...",
            "....o....o.o....",
        ],
    },
    Thing {
        template_id: 2,
        scale: 1.35,
        palette: &[('o', 0x1E1B2A), ('g', 0x7FA06A), ('d', 0x5F7F50), ('e', 0xF2C94C), ('w', 0xF4F0E0), ('b', 0x7A5232), ('c', 0x5C3B22)],
        rows: [
            "....oooooooo....",
            "...oggggggggo...",
            "..oggggggggggo..",
            "..ogoogggooggo..",
            "..ogeogggeoggo..",
            ".oogggddgggggoo.",
            ".ogwgooooogwggo.",
            "oggwggggggggwggo",
            "ogggggggggggggdo",
            "ogdggggggggggddo",
            "ogdobbbbbbbboddo",
            "oggobbbbbbbboggo",
            ".oo.obbccbbo.oo.",
            "....oggooggo....",
            "...ogggooggdo...",
            "...oooo..oooo...",
        ],
    },
    Thing {
        template_id: 3,
        scale: 1.25,
        palette: &[('o', 0x1E1B2A), ('g', 0x3F8F86), ('d', 0x2C6A66), ('l', 0x6CC0AE), ('e', 0xF6F1D0), ('r', 0xD84B4B), ('w', 0xF4F0E0)],
        rows: [
            "................",
            "...ooo....ooo...",
            "..oeeeo..oeeeo..",
            "..oeroo..oereo..",
            "..oeeeoooooeeo..",
            "..oogggggggggoo.",
            ".oglgggggggglggo",
            ".ogggggggggggggo",
            "oggwowowowowoggo",
            "oggowowowowowggo",
            "ogggggggggggggdo",
            "oggllllllllgggdo",
            ".oggllllllggddo.",
            "o.oggggggggddo.o",
            "ogooggooooggoogo",
            ".oo.oo....oo.oo.",
        ],
    },
    Thing {
        template_id: 4,
        scale: 1.8,
        palette: &[('o', 0x1E1B2A), ('r', 0xB5402E), ('d', 0x7E2A22), ('y', 0xE8A33A), ('l', 0xF0C566), ('e', 0xFFF3B0), ('g', 0x5A2A3A)],
        rows: [
            ".o............o.",
            "oyo...oooo...oyo",
            ".oo..orrrro..oo.",
            "..o.orrrrrro.o..",
            ".odo.oerreo.odo.",
            "oddoorrrrrroddoo",
            "oddddorddrodddgo",
            "ogddddorrodddggo",
            "ogdgoorllroogdgo",
            "ogoo.orllllo.ogo",
            ".o..orrllllro.o.",
            "....orrylylro...",
            "...orrrllllrro..",
            "...ordrryyrrdo..",
            "...orroooorro.oo",
            "....oo....oooooo",
        ],
    },
    Thing {
        template_id: 5,
        scale: 1.5,
        palette: &[('o', 0x1E1B2A), ('y', 0xF0C54A), ('r', 0xD84B4B), ('b', 0xDCD8C8), ('s', 0xB4AF9E), ('p', 0x4B2F66), ('q', 0x6B4690), ('e', 0x7DF0E0)],
        rows: [
            "...y..yy..y.....",
            "...yy.yy.yy...o.",
            "...yyyryryy..oso",
            "...oooooooo..oso",
            "..obbbbbbbbo.oso",
            "..obooobooobooso",
            "..oboeoboeob.oso",
            "..obbbbobbbo.oso",
            "...osbobobo.oyyo",
            "...oosososo..obo",
            "..oqppppppqo.obo",
            ".oqqppyypppqqobo",
            ".oqppppppppqooo.",
            ".oqpppyypppqo...",
            ".oqpppppppppqo..",
            "..oooooooooooo..",
        ],
    },
    Thing {
        template_id: 8,
        scale: 1.1,
        palette: &[('o', 0x1E1B2A), ('s', 0x8A8D96), ('d', 0x63666F), ('l', 0xB4B7BF), ('i', 0xD98B5F), ('j', 0xF2B78E)],
        rows: [
            "................",
            "................",
            ".....ooooo......",
            "....ollsssoo....",
            "...olssiisssoo..",
            "..olsssijisssso.",
            "..ossssiisssddo.",
            ".olsssssssjisddo",
            ".ossijsssiiisddo",
            ".osiiissssisdddo",
            "olssissssssssddo",
            "osssssijssssdddo",
            "ossssiiisssddddo",
            "oddsssisssdddddo",
            ".oddddddddddddo.",
            "..oooooooooooo..",
        ],
    },
    Thing {
        template_id: 9,
        scale: 1.6,
        palette: &[('o', 0x1E1B2A), ('g', 0x2F7A3A), ('l', 0x4FA04B), ('d', 0x1F5A2C), ('b', 0x7A4E2A), ('c', 0x5B381C), ('a', 0xC9812F)],
        rows: [
            "....oooooooo....",
            "..ooglllggggoo..",
            ".ogllllggagggdo.",
            "ogllgggggggggddo",
            "ogllgaggggggdddo",
            "oglggggggagggddo",
            "oggggggggggggddo",
            "oggagggdggggdddo",
            "odggggddgagddddo",
            ".oddggdddddddoo.",
            "..oooobbbcoooo..",
            ".....obbbco.....",
            ".....obcbco.....",
            ".....obbbco.....",
            "....obbbbcco....",
            "...ooooooooooo..",
        ],
    },
    Thing {
        template_id: 10,
        scale: 1.0,
        palette: &[('o', 0x2B5A3A), ('g', 0x3E8A4C), ('p', 0xB9A7F2), ('q', 0x8E78DE), ('w', 0xF6F2FF), ('y', 0xF5D66B)],
        rows: [
            "................",
            "......pp........",
            ".....pwwp.......",
            "....pwyywp......",
            ".....pwwp...pp..",
            "......qq...pwwp.",
            "..pp..go..pwyywp",
            ".pwwp.g....pwwp.",
            "pwyywpg.....qq..",
            ".pwwp.go...go...",
            "..qq..og..go....",
            "..og..og.go.....",
            "...goggogg.gg...",
            ".gggogggoggggg..",
            "..ggggoggggogg..",
            "....gggggg......",
        ],
    },
    Thing {
        template_id: 11,
        scale: 0.9,
        palette: &[('o', 0x1E1B2A), ('b', 0x8A5A32), ('l', 0xA8713F), ('d', 0x5F3B1E), ('y', 0xE8B93E), ('k', 0x8A6414)],
        rows: [
            "................",
            "................",
            "................",
            "..oooooooooooo..",
            ".ollllyyllllllo.",
            "olbbbbyybbbbbbdo",
            "obbbbbyybbbbbbdo",
            "oyyyyyyyyyyyyyyo",
            "oooooykkyooooooo",
            "olbbbyykyybbbbdo",
            "obbbbbyyybbbbbdo",
            "obdddddddddddddo",
            "obbbbbbbbbbbbbdo",
            "oddddddddddddddo",
            "oooooooooooooooo",
            "................",
        ],
    },
    Thing {
        template_id: 12,
        scale: 1.4,
        palette: &[('o', 0x1E1B2A), ('s', 0xA2A5AD), ('l', 0xC9CCD2), ('d', 0x74777F), ('c', 0x6FE0F0), ('w', 0xE8FDFF)],
        rows: [
            ".......oo.......",
            "......olso......",
            ".....olssdo.....",
            ".....olcsdo.....",
            "....olscssdo....",
            "....olcwcsdo....",
            "....olscssdo....",
            "....olscssdo....",
            "....olcwcsdo....",
            "....olscssdo....",
            "....olssssdo....",
            "...oolssssdoo...",
            "..ollllllllsdo..",
            ".olsssssssssddo.",
            ".oddddddddddddo.",
            "..oooooooooooo..",
        ],
    },
];

/// Colour of an NPC's name.
pub const NPC_NAME: Color32 = Color32::from_rgb(0xB4, 0xF0, 0xB0);

/// Colour of a monster's name.
const MONSTER_NAME: Color32 = Color32::from_rgb(0xFF, 0xB0, 0xA0);

/// What kind of entity it is. **Inputs:** `e`. **Output:** `npc`, `monster`, `resource` or `object`.
pub fn kind(e: &EntityView) -> &'static str {
    entity_template(e.template_id).map_or("object", |t| t.kind)
}

/// The pictures of all entities.
pub struct EntityArt {
    things: Sheet,
    /// Every NPC looks different, like players do.
    npcs: HashMap<i64, CharacterSheet>,
}

impl EntityArt {
    /// Draws and uploads the pictures. **Inputs:** `ctx`. **Output:** the art, without NPCs yet.
    pub fn new(ctx: &egui::Context) -> EntityArt {
        let sprites = THINGS.map(|t| Sprite::from_rows(&t.rows, t.palette));
        EntityArt {
            things: Sheet::new(ctx, "entities".into(), &sprites),
            npcs: HashMap::new(),
        }
    }

    /// Gets the looks of the NPCs ready; call it when the entities have changed.
    ///
    /// **Inputs:** `ctx`; `all` – the entities. **Output:** none.
    pub fn prepare(&mut self, ctx: &egui::Context, all: &[EntityView]) {
        self.npcs
            .retain(|id, _| all.iter().any(|e| e.entity_id == *id));
        for e in all.iter().filter(|e| kind(e) == "npc") {
            self.npcs
                .entry(e.entity_id)
                .or_insert_with(|| CharacterSheet::npc(ctx, e.template_id, e.entity_id));
        }
    }

    /// Where the picture of an entity goes.
    ///
    /// **Inputs:** `tile` – its tile on the screen; `e`. **Output:** the space of the picture.
    fn body(tile: Rect, e: &EntityView) -> Rect {
        let side = tile.width();
        match THINGS.iter().find(|t| t.template_id == e.template_id) {
            // Large ones grow upwards and to both sides.
            Some(t) => Rect::from_center_size(
                pos2(
                    tile.center().x,
                    tile.bottom() - side * (t.scale / 2.0 + 0.05),
                ),
                vec2(side, side) * t.scale,
            ),
            // People stand like players do.
            None => tile.translate(vec2(0.0, -side * 0.25)),
        }
    }

    /// Draws an entity.
    ///
    /// **Inputs:** `painter`; `tiles` – for the shadow; `tile` – its tile on the screen; `e`.
    /// **Output:** none.
    pub fn draw(&self, painter: &egui::Painter, tiles: &TileSet, tile: Rect, e: &EntityView) {
        let body = Self::body(tile, e);
        if matches!(kind(e), "npc" | "monster") {
            tiles.draw_shadow(painter, body);
        }
        if let Some(sheet) = self.npcs.get(&e.entity_id) {
            sheet.draw(painter, body, Dir::Down, 0);
        } else if let Some(i) = THINGS.iter().position(|t| t.template_id == e.template_id) {
            self.things.draw(painter, i, body);
        }
    }

    /// Writes the name of a person or monster above it; monsters also show their level and a health
    /// bar. The bar is always full, because nothing can hurt them yet.
    ///
    /// **Inputs:** `painter`; `tile` – its tile on the screen; `e`. **Output:** none.
    pub fn draw_tag(painter: &egui::Painter, tile: Rect, e: &EntityView) {
        let top = Self::body(tile, e).center_top();
        match kind(e) {
            "npc" => {
                let above = top - vec2(0.0, tile.height() * 0.05);
                label(painter, above, &e.name, 13.0, NPC_NAME);
            }
            "monster" => {
                let size = vec2(tile.width(), 6.0);
                let bar = Rect::from_center_size(top - vec2(0.0, 6.0), size);
                painter.rect_filled(bar.expand(1.0), 3.0, Color32::from_black_alpha(200));
                painter.rect_filled(bar, 2.0, theme::GREEN);
                let text = format!("{}  Lv {}", e.name, e.level);
                let above = bar.center_top() - vec2(0.0, 4.0);
                label(painter, above, &text, 13.0, MONSTER_NAME);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use common::static_data::ENTITY_TEMPLATES;

    use super::*;

    /// Every template that isn't a person has a picture of 16 × 16 pixels with known colours.
    #[test]
    fn every_template_has_a_picture() {
        for t in ENTITY_TEMPLATES {
            let thing = THINGS.iter().find(|x| x.template_id == t.id);
            assert_eq!(thing.is_some(), t.kind != "npc", "{}", t.name);
            for row in thing.iter().flat_map(|x| x.rows) {
                assert_eq!(row.len(), 16, "{}: {row}", t.name);
                let known = |c| c == '.' || thing.unwrap().palette.iter().any(|(p, _)| *p == c);
                assert!(row.chars().all(known), "{}: {row}", t.name);
            }
        }
    }
}
