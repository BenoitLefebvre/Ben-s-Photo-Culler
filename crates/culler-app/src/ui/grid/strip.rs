//! The filmstrip: the focused photo as in the loupe, and one row of thumbnails below
//! it that scrolls sideways.
//!
//! The row is the grid with a single column, laid on its side: what `Layout`, `Rows` and
//! `GridState` call the height of a cell is its width here.

use culler_core::PhotoId;
use eframe::egui::{Frame, Panel, Rect, ScrollArea, Sense, Ui, Vec2, pos2, vec2};

use super::arrange::{Arrangement, Form};
use super::{Action, Cells, Layout, act, measures, rows, show_cell, tight};
use crate::app::CullerApp;
use crate::settings::STRIP_SIZES;
use crate::theme;
use crate::ui::{loupe, message};

/// How much of the height the strip takes at most.
const MOST: f32 = 0.42;
/// The same where that is too little for cells of the usual kind. The large photo is
/// to be clearly larger than the one in the details.
const MOST_IF_LOW: f32 = 0.25;
/// From this width on, a cell has room for five stars, the cross and the label.
const LEAST: f32 = *STRIP_SIZES.start();
/// The same for the marks on a picture.
const LEAST_BARE: f32 = 102.0;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = ui.spacing().scroll.allocated_width();
    let room = ui.available_height() - bar;
    let (cell, is_bare) = cell(app.settings.strip_size, app.settings.thumbnails_only, room);
    let (gap, ..) = measures(is_bare);
    // Without names since it was asked for, not only for want of room.
    let is_tight = app.settings.thumbnails_only;
    let mut action = None;
    let panel = Panel::bottom("filmstrip")
        .frame(Frame::new().fill(theme::GRID))
        .resizable(false)
        .exact_size(cell.y + 2.0 * gap + bar);
    let near = panel
        .show(ui, |ui| {
            thumbnails(ui, app, cell, is_bare, is_tight, &mut action)
        })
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

/// The size of a cell that is `wanted` wide, or as much smaller as `room` asks for, and
/// whether it is bare. Where names and marks have no room, it is, whatever is chosen.
fn cell(wanted: f32, is_bare: bool, room: f32) -> (Vec2, bool) {
    let (gap, padding, rows) = measures(is_bare);
    let image = room * MOST - 2.0 * gap - 2.0 * padding - rows;
    let widest = (image / super::IMAGE_SHAPE + 2.0 * padding).floor();
    if widest >= LEAST {
        let width = wanted.min(widest);
        return (Layout::new(width + 2.0 * gap, width, is_bare).cell, is_bare);
    }
    // Low, but not too narrow for the marks.
    let (gap, padding, _) = measures(true);
    let height = (room * MOST_IF_LOW - 2.0 * gap).max(1.0).floor();
    let width = (height - 2.0 * padding) / super::IMAGE_SHAPE + 2.0 * padding;
    (vec2(width.floor().max(LEAST_BARE), height), true)
}

/// Returns the photos on screen, and then those around them.
fn thumbnails(
    ui: &mut Ui,
    app: &mut CullerApp,
    cell: Vec2,
    is_bare: bool,
    is_tight: bool,
    action: &mut Option<Action>,
) -> Vec<PhotoId> {
    let (gap, padding, _) = measures(is_bare);
    let width = ui.available_width();
    let strip = cell.y + 2.0 * gap;
    let layout = match is_tight {
        true => {
            let height = strip - 2.0 * rows::GAP;
            let most = width - 2.0 * rows::GAP;
            Arrangement::Tight(app.arrange_pictures(Form::Strip { height, most }, ui.ctx()))
        }
        false => Arrangement::Equal(Layout {
            columns: 1,
            cell: vec2(cell.y, cell.x),
            gap,
        }),
    };
    let focused = app.focused_cell();
    let is_other = width != app.grid.height || app.grid.layout.as_ref() != Some(&layout);
    if is_other && (focused.as_ref()).is_some_and(|cell| app.grid.shows_part(cell)) {
        app.grid.reveal_focus();
    }
    app.grid.height = width;
    // All of a cell.
    app.grid.marks = f32::INFINITY;
    if !is_tight {
        let image = cell.x - 2.0 * padding;
        app.grid.image_pixels = image * ui.pixels_per_point();
    }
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
    if let Some(offset) = app
        .grid
        .target(layout.clone(), shown, focused.as_ref(), width)
    {
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        area = area.horizontal_scroll_offset(offset);
    }
    let output = area.show_viewport(ui, |ui, view| {
        let (left, right) = (view.left().max(0.0), view.left().max(0.0) + width);
        let size = vec2(layout.height(shown.len()), strip);
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());

        let on_screen = layout.cells(left, right, 0, shown.len());
        let around = layout.cells_around(left, right, shown.len());
        let near = on_screen.clone().chain(on_screen.end..around.end);
        let near = shown.photos_in(near.chain(around.start..on_screen.start));
        // As the large photo will say too.
        let focused = app.selection.focused();
        let beside = focused.map_or(Vec::new(), |id| loupe::neighbours(app, id));
        app.library.set_priority(focused, &near, &beside);

        app.grid.on_screen.clear();
        app.grid.hovered = None;
        let mut largest = 0.0f32;
        for index in layout.cells(left, right, 1, shown.len()) {
            let from_left = layout.row_top(index);
            let wide = layout.cell_height(index);
            let at = all.min + vec2(from_left, layout.gap());
            let size = vec2(wide, strip - 2.0 * layout.gap());
            let rect = Rect::from_min_size(pos2(at.x, at.y), size);
            if on_screen.contains(&index) {
                if ui.rect_contains_pointer(rect) {
                    app.grid.hovered = Some(shown.get(index));
                }
                let seen = (shown.get(index), from_left - left, wide);
                app.grid.on_screen.push(seen);
            }
            if is_tight {
                largest = largest.max(size.max_elem());
                tight::show(ui, app, photos[index], rect, action);
            } else {
                show_cell(ui, app, photos[index], rect, is_bare, action);
            }
        }
        if is_tight {
            tight::note_largest(ui, app, largest);
        }
        near
    });
    app.grid.offset = output.state.clamped_offset().x;
    output.inner
}
