//! The black bar across the top of the window, which is also its title bar: the
//! icon and the name of the app, a button for the shortcuts, and the version.

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, FontId, Frame, Id, Image, Layout, Margin, Panel,
    Role, Sense, Stroke, TextureHandle, TextureOptions, Ui, WidgetInfo, vec2,
};
use image::imageops::{FilterType, resize};

use super::marks;
use crate::app::{CullerApp, TITLE};
use crate::title_bar::HEIGHT;

// The measures of the bar in the user's other app.
const ICON_SIDE: f32 = 32.0;
/// The disc of the icon. That of the other app has a clear edge around it, and ours
/// has none.
const DISC: f32 = 26.0;
const NAME_SIZE: f32 = 18.0;
const VERSION_SIZE: f32 = 14.0;
/// Left and right of everything in the bar.
const MARGIN: f32 = 20.0;
const GAP: f32 = 12.0;

/// The round `icon.svg`, drawn as `packaging/README.md` says.
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon-128.png");

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = Frame::new().fill(Color32::BLACK).inner_margin(Margin::ZERO);
    let title_bar = app.title_bar;
    // The buttons of the system do not grow when egui is zoomed, and nothing beside
    // them should.
    let scale = title_bar.height / HEIGHT;
    let panel = Panel::top("name")
        .frame(bar)
        .exact_size(title_bar.height)
        .show_separator_line(false);
    panel.show(ui, |ui| {
        // Below the button, which takes its own clicks.
        let whole = ui.max_rect();
        // Not reached with Tab, as it does nothing for the keyboard.
        let sense = Sense::CLICK | Sense::DRAG;
        let empty = ui.interact(whole, ui.scope_id().with("empty"), sense);
        if !app.is_dismissing && title_bar.act(ui.ctx(), &empty) {
            app.is_moving_window = true;
        }
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // After the three buttons of the window.
            let edge = (ICON_SIDE - DISC) / 2.0 * scale;
            let start = match title_bar.buttons_end > 0.0 {
                true => title_bar.buttons_end + GAP * scale,
                false => MARGIN * scale,
            };
            ui.add_space(start + edge);
            let side = DISC * scale;
            let icon = Image::new(&icon(ui.ctx(), side))
                .fit_to_exact_size(vec2(side, side))
                .alt_text(TITLE);
            ui.add(icon);
            ui.add_space(edge + GAP * scale);
            name(ui, scale);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(MARGIN * scale);
                version(ui, scale);
                ui.add_space(GAP * scale);
                shortcuts_button(ui, app, scale);
            });
        });
    });
}

/// Without a third number that is zero.
fn short_version() -> &'static str {
    let version = env!("CARGO_PKG_VERSION");
    match version.strip_suffix(".0") {
        Some(short) if short.contains('.') => short,
        _ => version,
    }
}

fn version(ui: &mut Ui, scale: f32) {
    let font = FontId::proportional(VERSION_SIZE * scale);
    let color = Color32::WHITE.gamma_multiply(0.8);
    let text = ui
        .painter()
        .layout_no_wrap(format!("v{}", short_version()), font, color);
    let (place, label) = ui.allocate_exact_size(text.size(), Sense::hover());
    ui.painter().galley(place.min, text, color);
    label.widget_info(|| {
        WidgetInfo::labeled(Role::Label, true, format!("Version {}", short_version()))
    });
}

fn shortcuts_button(ui: &mut Ui, app: &mut CullerApp, scale: f32) {
    let name = "Keyboard shortcuts (?)";
    // Not to be reached with Tab: who uses the keyboard has the key.
    // A drag that begins on it is not for the bar below it.
    let sense = Sense::CLICK | Sense::DRAG;
    let (place, button) = ui.allocate_exact_size(vec2(30.0, 30.0) * scale, sense);
    marks::finish_button(ui, place, &button, name, false, |painter, at, color| {
        painter.circle_stroke(at, 8.5 * scale, Stroke::new(1.3 * scale, color));
        let font = FontId::proportional(13.0 * scale);
        painter.text(at, Align2::CENTER_CENTER, "?", font, color);
    });
    if button.on_hover_text(name).clicked() && !app.is_dismissing {
        app.shortcuts.is_open = true;
    }
}

/// A screen reader finds it as the text of the icon.
fn name(ui: &mut Ui, scale: f32) {
    let font = FontId::proportional(NAME_SIZE * scale);
    let text = ui
        .painter()
        .layout_no_wrap(TITLE.to_owned(), font, Color32::WHITE);
    let (place, _) = ui.allocate_exact_size(text.size(), Sense::hover());
    ui.painter().galley(place.min, text, Color32::WHITE);
}

/// The icon with as many pixels as it covers on screen, as the texture is not
/// scaled down smoothly. Made again only for a screen of another density.
fn icon(ctx: &egui::Context, side: f32) -> TextureHandle {
    let side = (side * ctx.pixels_per_point()).round() as u32;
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
