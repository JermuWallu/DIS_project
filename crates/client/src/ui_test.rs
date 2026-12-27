//! Helpers for UI tests: draw a screen without a window, read its texts and click on them.

use eframe::egui::{
    self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Ui, pos2, vec2,
};

/// The texts on the screen with the centre of each.
pub type Texts = Vec<(String, Pos2)>;

/// Draws one frame of a 1280 × 800 window.
///
/// **Inputs:** `ctx`; `draw` – the screen; `events` – what the user does. **Output:** the texts.
pub fn frame(ctx: &egui::Context, draw: &mut dyn FnMut(&mut Ui), events: Vec<Event>) -> Texts {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
        focused: true,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| draw(ui));
    out.textures_delta.clear(); // nothing is painted
    let mut texts = vec![];
    for clipped in out.shapes {
        let shapes = match clipped.shape {
            Shape::Vec(v) => v,
            one => vec![one],
        };
        for shape in shapes {
            if let Shape::Text(t) = shape {
                texts.push((
                    t.galley.text().to_string(),
                    t.visual_bounding_rect().center(),
                ));
            }
        }
    }
    texts
}

/// Clicks on a text and lets the screen settle.
///
/// **Inputs:** `ctx`, `draw`; `text` – exact text. **Output:** the texts afterwards.
/// **Errors:** panics if the text isn't there.
pub fn click(ctx: &egui::Context, draw: &mut dyn FnMut(&mut Ui), text: &str) -> Texts {
    let texts = frame(ctx, draw, vec![]);
    let pos = texts.iter().rfind(|(t, _)| t == text);
    let pos = pos.unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1;
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(ctx, draw, vec![Event::PointerMoved(pos), button(true)]);
    frame(ctx, draw, vec![button(false)]);
    frame(ctx, draw, vec![]);
    frame(ctx, draw, vec![])
}

/// Whether a text is on the screen. **Inputs:** `texts`, `text` – exact. **Output:** `true` if so.
pub fn has(texts: &Texts, text: &str) -> bool {
    texts.iter().any(|(t, _)| t == text)
}
