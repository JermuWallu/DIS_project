//! The game's logo: pixel art of 40 × 40, stored 8 times larger in `assets/logo.png` so that the
//! README and the desktop can use the same file.

use eframe::egui::{
    self, Color32, ColorImage, IconData, TextureFilter, TextureHandle, TextureOptions,
};

/// Width and height of the art in its own pixels.
const SIZE: usize = 40;

/// Decodes the logo file. **Inputs:** none. **Output:** the picture, for the window's icon.
pub fn icon() -> IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo.png"))
        .expect("the logo is part of the program and is a PNG file")
}

/// The logo in its own pixels, so it can be drawn sharp at any size.
///
/// **Inputs:** none. **Output:** the picture, [`SIZE`] × [`SIZE`].
fn picture() -> ColorImage {
    let file = icon();
    let width = file.width as usize;
    let scale = width / SIZE;
    let pixels = (0..SIZE * SIZE).map(|i| {
        let at = 4 * (i / SIZE * scale * width + i % SIZE * scale);
        let [r, g, b, a] = [0, 1, 2, 3].map(|k| file.rgba[at + k]);
        Color32::from_rgba_unmultiplied(r, g, b, a)
    });
    ColorImage::new([SIZE, SIZE], pixels.collect())
}

/// The logo, ready to be drawn.
pub struct Logo(TextureHandle);

impl Logo {
    /// Uploads the logo. **Inputs:** `ctx`. **Output:** the logo.
    pub fn new(ctx: &egui::Context) -> Logo {
        // Sharp pixels when enlarged, smooth when shrunk.
        let options = TextureOptions {
            minification: TextureFilter::Linear,
            ..TextureOptions::NEAREST
        };
        Logo(ctx.load_texture("logo", picture(), options))
    }

    /// Draws the logo. **Inputs:** `ui`; `size` – width and height in points. **Output:** none.
    pub fn show(&self, ui: &mut egui::Ui, size: f32) {
        ui.add(egui::Image::new((self.0.id(), egui::Vec2::splat(size))).alt_text("WOAH logo"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel of the art is one square of a single colour in the file, so taking one point of
    /// each square loses nothing.
    #[test]
    fn the_file_is_enlarged_pixel_art() {
        let (file, art) = (icon(), picture());
        let (width, height) = (file.width as usize, file.height as usize);
        assert_eq!(art.resolution(), [SIZE, SIZE]);
        assert_eq!((width, width % SIZE), (height, 0));
        assert!(width > 0);
        let scale = width / SIZE;
        for (i, rgba) in file.rgba.chunks(4).enumerate() {
            let (x, y) = (i % width / scale, i / width / scale);
            assert_eq!(rgba, art[(x, y)].to_srgba_unmultiplied(), "at {x}, {y}");
        }
    }

    /// The background is transparent and the middle isn't.
    #[test]
    fn only_the_background_is_transparent() {
        let art = picture();
        assert_eq!(art[(0, 0)].a(), 0);
        assert_eq!(art[(SIZE - 1, SIZE - 1)].a(), 0);
        assert_eq!(art[(SIZE / 2, SIZE / 2)].a(), 255);
    }
}
