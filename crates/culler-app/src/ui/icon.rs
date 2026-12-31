//! The icon of a folder, wherever one is drawn.

use std::path::Path;

use eframe::egui::emath::GuiRounding;
use eframe::egui::{Color32, Pos2, Rect, Ui, Vec2, pos2};

use super::marks;
use crate::app::CullerApp;
use crate::icons::IconSize;
use crate::theme;

/// Of the icons in lists, in points.
pub const SMALL: f32 = 16.0;

/// Draws the icon of `folder` in a square of `side` points, or until it is
/// there, a plain folder. That is all there is for one that `is_gone`: to ask
/// for its icon would only keep a thread waiting.
pub fn show(ui: &Ui, app: &mut CullerApp, folder: &Path, center: Pos2, side: f32, is_gone: bool) {
    let scale = ui.pixels_per_point();
    let area = Rect::from_center_size(center, Vec2::splat(side));
    // One pixel of the icon for each on screen.
    let pixels = (side * scale).round();
    let corner = area.min.round_to_pixels(scale);
    let area = Rect::from_min_size(corner, Vec2::splat(pixels / scale));
    let size = IconSize {
        pixels: pixels as u32,
        scale: if scale > 1.25 { 2 } else { 1 },
    };
    // Without the volumes, it may not be clear which thread is to ask.
    let wait = app.tree.wait_for_volumes(folder);
    if let Some(wait) = wait {
        ui.ctx().request_repaint_after(wait);
    }
    let texture = match is_gone || wait.is_some() {
        true => None,
        false => {
            let drive = || app.tree.volume_of(folder).path;
            app.icons.get(folder, size, drive)
        }
    };
    match texture {
        Some(texture) => {
            let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            ui.painter()
                .image(texture.id(), area, whole, Color32::WHITE);
        }
        None => {
            let color = if is_gone {
                theme::SELECTED
            } else {
                theme::FAINT
            };
            marks::folder(ui.painter(), area, color);
        }
    }
}
