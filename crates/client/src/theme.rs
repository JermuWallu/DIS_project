//! Look and feel taken from the Part 1 mock-ups: dark navy background, gold accents, and small
//! blue "database badges" that show which database a panel was read from.

use eframe::egui::{self, Color32, RichText, Stroke, Visuals};

/// Gold accent (titles, primary buttons).
pub const GOLD: Color32 = Color32::from_rgb(0xE8, 0xC0, 0x6A);
/// Panel background.
pub const PANEL: Color32 = Color32::from_rgb(0x12, 0x16, 0x22);
/// Window background.
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0E, 0x18);
/// Database badge text.
pub const BADGE: Color32 = Color32::from_rgb(0x7F, 0xB4, 0xF0);
/// Status colours.
pub const GREEN: Color32 = Color32::from_rgb(0x5F, 0xC8, 0x7A);
pub const RED: Color32 = Color32::from_rgb(0xE0, 0x60, 0x60);
pub const AMBER: Color32 = Color32::from_rgb(0xE8, 0xA8, 0x40);

/// Applies the WOAH theme to the egui context.
///
/// **Inputs:** `ctx`. **Output:** none; changes the context's visuals.
pub fn apply(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(0x08, 0x0A, 0x12);
    v.selection.bg_fill = Color32::from_rgb(0x8A, 0x6A, 0x2A);
    v.selection.stroke = Stroke::new(1.0, GOLD);
    v.hyperlink_color = GOLD;
    ctx.set_visuals(v);
}

/// A gold heading. **Inputs:** `text`. **Output:** styled text.
pub fn title(text: &str) -> RichText {
    RichText::new(text).color(GOLD).size(24.0).strong()
}

/// A section heading inside a panel. **Inputs:** `text`. **Output:** styled text.
pub fn section(text: &str) -> RichText {
    RichText::new(text).color(GOLD).size(16.0).strong()
}

/// Shows a "database badge" naming the node a panel's data came from (every screen marks this,
/// as in the Part 1 mock-ups).
///
/// **Inputs:** `ui`; `db` – node or database name. **Output:** none.
pub fn db_badge(ui: &mut egui::Ui, db: &str) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, BADGE.gamma_multiply(0.6)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(db).monospace().color(BADGE).size(12.0));
        });
}

/// A framed card used for every panel. **Inputs:** `ui`, `add` – contents. **Output:** none.
pub fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, Color32::from_rgb(0x2A, 0x30, 0x40)))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(12))
        .show(ui, add);
}

/// A gold primary button. **Inputs:** `ui`, `text`. **Output:** the button response.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(Color32::BLACK).strong())
            .fill(GOLD)
            .min_size(egui::vec2(120.0, 28.0)),
    )
}

/// A small light that shows whether somebody is there.
///
/// **Inputs:** `ui`; `on`. **Output:** none.
pub fn light(ui: &mut egui::Ui, on: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    let painter = ui.painter();
    if on {
        painter.circle_filled(rect.center(), 4.0, GREEN);
    } else {
        painter.circle_stroke(rect.center(), 3.5, Stroke::new(1.0, Color32::GRAY));
    }
}

/// Shows an error or info message line if there is one.
///
/// **Inputs:** `ui`; `msg` – `Some((is_error, text))`. **Output:** none.
pub fn message(ui: &mut egui::Ui, msg: &Option<(bool, String)>) {
    if let Some((err, text)) = msg {
        ui.colored_label(if *err { RED } else { GREEN }, text);
    }
}
