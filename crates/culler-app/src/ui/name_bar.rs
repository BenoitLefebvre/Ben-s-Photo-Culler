//! The black bar across the top of the window: the icon and the name of the app.

use eframe::egui::{
    self, Color32, ColorImage, FontId, Frame, Id, Image, Margin, Panel, Sense, TextureHandle,
    TextureOptions, Ui, vec2,
};
use image::imageops::{FilterType, resize};

use crate::app::TITLE;

const ICON_SIDE: f32 = 28.0;
const NAME_SIZE: f32 = 17.0;

/// `packaging/icon-small.svg`, drawn as `packaging/README.md` says.
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon-128.png");

pub fn show(ui: &mut Ui) {
    let bar = Frame::new()
        .fill(Color32::BLACK)
        .inner_margin(Margin::symmetric(16, 0));
    let panel = Panel::top("name")
        .frame(bar)
        .exact_size(44.0)
        .show_separator_line(false);
    panel.show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let icon = Image::new(&icon(ui.ctx()))
                .fit_to_exact_size(vec2(ICON_SIDE, ICON_SIDE))
                .alt_text(TITLE);
            ui.add(icon);
            name(ui);
        });
    });
}

/// egui has no bold font, so the name is painted three times, each a little
/// further right. A screen reader finds it as the text of the icon.
fn name(ui: &mut Ui) {
    let font = FontId::proportional(NAME_SIZE);
    let text = ui
        .painter()
        .layout_no_wrap(TITLE.to_owned(), font, Color32::WHITE);
    let (place, _) = ui.allocate_exact_size(text.size(), Sense::hover());
    for shift in [0.0, 0.4, 0.8] {
        let at = place.left_top() + vec2(shift, 0.0);
        ui.painter().galley(at, text.clone(), Color32::WHITE);
    }
}

/// The icon with as many pixels as it covers on screen, as the texture is not
/// scaled down smoothly. Made again only for a screen of another density.
fn icon(ctx: &egui::Context) -> TextureHandle {
    let side = (ICON_SIDE * ctx.pixels_per_point()).round() as u32;
    let id = Id::unique("name bar icon");
    let kept: Option<TextureHandle> = ctx.data(|data| data.get_temp(id));
    if let Some(texture) = kept.filter(|texture| texture.resolution()[0] == side as usize) {
        return texture;
    }
    let pixels = icon_pixels(side);
    let texture = ctx.load_texture("name bar icon", pixels, TextureOptions::LINEAR);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

fn icon_pixels(side: u32) -> ColorImage {
    let mut image = image::load_from_memory(ICON_PNG)
        .expect("the built-in icon")
        .to_rgba8();
    // Premultiplied, so that clear pixels do not darken the edge.
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        pixel.0 = Color32::from_rgba_unmultiplied(r, g, b, a).to_array();
    }
    let small = resize(&image, side, side, FilterType::CatmullRom);
    let size = [side as usize; 2];
    ColorImage::from_rgba_premultiplied(size, small.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_icon_has_128_pixels_and_clear_corners() {
        let image = image::load_from_memory(ICON_PNG).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (128, 128));
        for (x, y) in [(0, 0), (127, 0), (0, 127), (127, 127)] {
            assert_eq!(image.get_pixel(x, y)[3], 0, "at {x}, {y}");
        }
        assert_eq!(image.get_pixel(64, 64)[3], 255);
    }
}
