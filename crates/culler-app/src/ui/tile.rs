//! A folder in the grid.

use std::path::Path;

use eframe::egui::{Align2, Id, Pos2, Rect, Role, Sense, Ui, WidgetInfo, vec2};

use super::grid::{self, Action};
use super::{drag, folders, icon, marks, new_folder};
use crate::app::CullerApp;
use crate::app::new_folder::Place;
use crate::theme;

/// The sides that an icon can have, in physical pixels. Between them, an icon
/// keeps its size, so that a new one is not needed for every step of the slider.
const SIDES: [f32; 12] = [
    48.0, 64.0, 80.0, 96.0, 128.0, 160.0, 192.0, 256.0, 320.0, 384.0, 448.0, 512.0,
];

/// The largest side that fits in `room`.
fn side(room: f32) -> f32 {
    let fitting = SIDES.into_iter().rev().find(|side| *side <= room);
    fitting.unwrap_or(SIDES[0])
}

/// The middle and the side of the icon, and the place of the name beside it, in a tile
/// that is hardly higher than them.
fn beside(rect: Rect) -> (Pos2, f32, Rect) {
    let inside = rect.shrink2(vec2(8.0, 3.0));
    let side = inside.height();
    let (icon, name) = inside.split_left_right_at_x(inside.left() + side);
    let name = name.with_min_x(name.left() + 6.0);
    let name = Rect::from_center_size(name.center(), vec2(name.width(), 22.0));
    (icon.center(), side, name)
}

pub fn show(
    ui: &mut Ui,
    app: &mut CullerApp,
    folder: &Path,
    rect: Rect,
    action: &mut Option<Action>,
) {
    let coming = app.new_folder.name_of(folder).map(str::to_owned);
    let name = coming.unwrap_or_else(|| crate::tree::name(folder));
    let is_focused = app.focused_folder() == Some(folder);
    let is_hovered = ui.rect_contains_pointer(rect) && !app.drag.is_on();
    // Not reached with Tab, like the photos.
    let response = ui.interact(rect, Id::unique(("folder", folder)), Sense::CLICK);
    response.widget_info(|| {
        let text = format!("{name}, folder");
        WidgetInfo::selected(Role::ListBoxOption, true, is_focused, text)
    });
    if ui.is_rect_visible(rect) {
        grid::paint_plate(ui.painter(), rect, is_focused, is_focused, is_hovered);
        let absence = app.tree.absence(folder);
        if app.drag_over(ui, rect, folder, absence) == Some(true) {
            drag::mark_target(ui.painter(), rect);
        }
        let (center, side, name_row) = match app.settings.thumbnails_only {
            true => beside(rect),
            false => {
                let (image, name_row) = grid::image_and_name(rect, false);
                let scale = ui.pixels_per_point();
                let side = side(image.width().min(image.height()) * scale) / scale;
                (image.center(), side, name_row)
            }
        };
        icon::show(ui, app, folder, center, side, false);
        if app.new_folder.is_field_at(&Place::Tile, folder) {
            return new_folder::field(ui, app, name_row, theme::small());
        }
        let font = theme::small();
        let shown = marks::shorten(ui, &name, &font, name_row.width());
        if is_hovered && shown != name {
            grid::tip(ui, name_row, Id::unique(("folder name", folder)), &name);
        }
        let at = name_row.left_center();
        ui.painter()
            .text(at, Align2::LEFT_CENTER, shown, font, theme::TEXT);
    }

    if folders::menu(&response, folder, app.is_favorite(folder)) {
        app.toggle_favorite(folder);
    }
    if response.double_clicked() {
        *action = Some(Action::OpenFolder(folder.to_owned()));
    } else if response.clicked() {
        let modifiers = ui.input(|input| input.modifiers);
        *action = Some(Action::Focus(folder.to_owned(), modifiers));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_never_larger_than_its_room() {
        for (room, expected) in [
            (93.0, 80.0),
            (96.0, 96.0),
            (400.0, 384.0),
            (900.0, 512.0),
            (10.0, 48.0),
        ] {
            assert_eq!(side(room), expected);
        }
    }
}
