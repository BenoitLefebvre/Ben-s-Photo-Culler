//! The filmstrip: the focused photo as in the loupe, and one row of thumbnails below
//! it that scrolls sideways.
//!
//! The row is the grid with a single column, laid on its side: what `Layout` and
//! `GridState` call the height of a cell is its width here.

use culler_core::PhotoId;
use eframe::egui::{Frame, Panel, Rect, ScrollArea, Sense, Ui, Vec2, pos2, vec2};

use super::{Action, Cells, Layout, act, measures, padding, show_cell};
use crate::app::CullerApp;
use crate::theme;
use crate::ui::{loupe, message};

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = ui.spacing().scroll.allocated_width();
    let is_bare = app.settings.thumbnails_only;
    let room = ui.available_height() - bar;
    let cell = cell(app.settings.strip_size, is_bare, room);
    let (gap, ..) = measures(is_bare);
    let mut action = None;
    let panel = Panel::bottom("filmstrip")
        .frame(Frame::new().fill(theme::GRID))
        .resizable(false)
        .exact_size(cell.y + 2.0 * gap + bar);
    let near = panel
        .show(ui, |ui| thumbnails(ui, app, cell, gap, &mut action))
        .inner;

    let area = ui.available_rect_before_wrap();
    app.grid.above = Some(area);
    if app.selection.focused().is_some() {
        loupe::photo(ui, app, &near);
    } else {
        let text = "No photo is selected. Click one below, or press an arrow key.";
        message::in_the_middle(ui, area, text);
    }
    act(app, action);
}

/// The size of a cell that is `wanted` wide, or as much smaller as leaves half of
/// `room` to the large photo.
fn cell(wanted: f32, is_bare: bool, room: f32) -> Vec2 {
    let (gap, padding, rows) = measures(is_bare);
    let highest = room / 2.0 - 2.0 * gap - 2.0 * padding - rows;
    let widest = highest / super::IMAGE_SHAPE + 2.0 * padding;
    let width = wanted.min(widest).max(1.0).floor();
    Layout::new(width + 2.0 * gap, width, is_bare).cell
}

/// Returns the photos on screen, and then those around them.
fn thumbnails(
    ui: &mut Ui,
    app: &mut CullerApp,
    cell: Vec2,
    gap: f32,
    action: &mut Option<Action>,
) -> Vec<PhotoId> {
    let layout = Layout {
        columns: 1,
        cell: vec2(cell.y, cell.x),
        gap,
    };
    let width = ui.available_width();
    let focused = app.focused_cell();
    if width != app.grid.height && (focused.as_ref()).is_some_and(|cell| app.grid.shows_part(cell))
    {
        app.grid.reveal_focus();
    }
    app.grid.height = width;
    app.grid.marks = layout.cell.y;
    let image = cell.x - 2.0 * padding(app.settings.thumbnails_only);
    app.grid.image_pixels = image * ui.pixels_per_point();
    let photos = app.selection.visible().to_vec();
    let shown = Cells {
        folders: &[],
        photos: &photos,
    };

    // The wheel turns up and down only.
    ui.style_mut().always_scroll_the_only_direction = true;
    let mut area = ScrollArea::horizontal()
        .id_salt("filmstrip")
        .auto_shrink(false);
    if let Some(offset) = app.grid.target(layout, shown, focused.as_ref(), width) {
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        area = area.horizontal_scroll_offset(offset);
    }
    let output = area.show_viewport(ui, |ui, view| {
        let (left, right) = (view.left().max(0.0), view.left().max(0.0) + width);
        let size = vec2(layout.height(shown.len()), cell.y + 2.0 * gap);
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());

        let on_screen = layout.cells(left, right, 0, shown.len());
        let more = (width / layout.row_height()).ceil() as usize;
        let around = layout.cells(left, right, more, shown.len());
        let near = on_screen.clone().chain(on_screen.end..around.end);
        let near = shown.photos_in(near.chain(around.start..on_screen.start));
        // As the large photo will say too.
        let focused = app.selection.focused();
        let beside = focused.map_or(Vec::new(), |id| loupe::neighbours(app, id));
        app.library.set_priority(focused, &near, &beside);

        app.grid.on_screen.clear();
        app.grid.hovered = None;
        for index in layout.cells(left, right, 1, shown.len()) {
            let from_left = layout.row_top(index);
            let at = all.min + vec2(from_left, gap);
            let rect = Rect::from_min_size(pos2(at.x, at.y), cell);
            if on_screen.contains(&index) {
                if ui.rect_contains_pointer(rect) {
                    app.grid.hovered = Some(shown.get(index));
                }
                app.grid
                    .on_screen
                    .push((shown.get(index), from_left - left));
            }
            show_cell(ui, app, photos[index], rect, gap, action);
        }
        near
    });
    app.grid.offset = output.state.clamped_offset().x;
    output.inner
}
