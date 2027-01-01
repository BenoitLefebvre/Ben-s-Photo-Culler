//! A picture among others that stand close together: nothing around it, and everything
//! there is to say about the photo is on it.

use culler_core::PhotoId;
use culler_xmp::Rating;
use eframe::egui::{
    Align2, Color32, CornerRadius, Id, Painter, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};

use super::rows::GAP;
use super::{Action, describe, fit, paint_image, respond};
use crate::app::CullerApp;
use crate::library::Size;
use crate::theme;
use crate::ui::{inspect, marks, plate, stacks};

/// How much of the lower end of a picture its marks can take.
pub const MARKS: f32 = 40.0;
/// Between the edge of the picture and what stands on it, clear of the thickest line.
const AWAY: f32 = 6.0;
/// The photos behind a closed stack look out this far, above and on the right.
const BEHIND: f32 = 5.0;
/// Narrower pictures have no room for words.
const ROOM_FOR_WORDS: f32 = 110.0;

/// The height of rows with pictures about as large as those in cells of this `width`.
/// There, wide pictures are a little lower than this, and tall ones higher.
pub fn height_for(width: f32) -> f32 {
    (width * 0.7).round()
}

/// To be called when all pictures of this frame are drawn: the long side of the largest.
/// Its texture decides for all of them how fine they have to be.
pub fn note_largest(ui: &Ui, app: &mut CullerApp, points: f32) {
    let pixels = points * ui.pixels_per_point();
    if app.grid.image_pixels != pixels {
        app.grid.image_pixels = pixels;
        // It is asked for at the start of a frame.
        ui.ctx().request_repaint();
    }
}

/// Where a picture of this `shape` is in `room`, all of it. It fills the room if only
/// rounding is in the way.
fn picture_in(room: Rect, shape: Vec2) -> Rect {
    let picture = fit(shape, room);
    let left = room.size() - picture.size();
    if left.max_elem() <= 1.0 {
        room
    } else {
        picture
    }
}

pub fn show(
    ui: &mut Ui,
    app: &mut CullerApp,
    id: PhotoId,
    place: Rect,
    action: &mut Option<Action>,
) {
    // Even off screen, so that it is there when scrolled to.
    let pixels = place.size().max_elem() * ui.pixels_per_point();
    // A panorama can be as wide as the window.
    let is_large = pixels > 2.0 * Size::Grid.max_edge().unwrap_or(0) as f32;
    let look = app.look;
    let mut get = |size| (app.textures).get(ui.ctx(), &mut app.library, id, size, look);
    let grid = get(Size::Grid);
    let large = if is_large { get(Size::Large) } else { None };
    if let Some(grid) = &grid {
        app.note_shape(ui.ctx(), id, grid.resolution());
    }
    let shape = app.shape_of_place(id);
    let Some(photo) = app.photo(id) else {
        return;
    };
    let is_selected = app.selection.contains(id);
    let is_focused = app.selection.focused() == Some(id);
    let is_hovered = ui.rect_contains_pointer(place) && !app.drag.is_on();
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    let name = crate::tree::name(&photo.primary);
    let stack = app.stacks.about(id);
    // Not reached with Tab: the arrow keys move between photos.
    let mut response = ui.interact(place, Id::unique(("photo", id)), Sense::CLICK);
    response.widget_info(|| {
        let text = describe(photo, &name) + &stacks::describe(stack);
        WidgetInfo::selected(Role::ListBoxOption, true, is_selected, text)
    });
    if !ui.is_rect_visible(place) {
        return;
    }

    let painter = ui.painter();
    stacks::paint_band(painter, place, GAP, stack);
    let mut room = place;
    if stack.is_some_and(|stack| !stack.is_open) {
        room.min.y += BEHIND;
        room.max.x -= BEHIND;
    }
    let texture = large.or(grid);
    let size = texture.as_ref().map(|texture| texture.resolution_vec2());
    let mut picture = picture_in(room, size.unwrap_or(vec2(shape, 1.0)));
    if stack.is_some_and(|stack| !stack.is_open) {
        picture = picture.translate(room.left_bottom() - picture.left_bottom());
    }
    stacks::paint_behind(painter, picture, stack);
    match &texture {
        Some(texture) => {
            let light = if is_rejected { 80 } else { 255 };
            paint_image(painter, texture, picture, Color32::from_gray(light));
        }
        None => {
            painter.rect_filled(picture, CornerRadius::ZERO, theme::PLACEHOLDER);
        }
    }
    if photo.problem.is_some() {
        let center = picture.center();
        let has_words = picture.width() >= ROOM_FOR_WORDS;
        let up = if has_words { 10.0 } else { 0.0 };
        marks::warning(painter, center - vec2(0.0, up), 9.0, theme::WEAK_TEXT);
        if has_words {
            let (at, font) = (center + vec2(0.0, 12.0), theme::small());
            let text = "Cannot be shown";
            painter.text(at, Align2::CENTER_CENTER, text, font, theme::WEAK_TEXT);
        }
    }
    if is_hovered {
        response = response.on_hover_text(plate::tip(photo, &name));
    }

    if texture.is_some() {
        let painter = painter.with_clip_rect(ui.clip_rect().intersect(picture));
        inspect::marks(ui, app, &painter, id, &[Size::Grid], picture);
    }
    paint_line(ui.painter(), picture, is_selected, is_focused, is_hovered);
    if let Some(photo) = app.photo(id) {
        plate::show_within(ui.painter(), photo, picture, AWAY);
    }
    // In the strip, every photo of a stack is there, and nothing to open.
    let corner = match picture.width() >= super::rows::LEAST {
        true => picture,
        false => Rect::from_min_max(pos2(place.left(), picture.top()), place.max),
    };
    let corner = corner.shrink(AWAY - 2.0);
    let is_stack_clicked = !app.is_strip() && stacks::number(ui, id, &name, corner, stack);
    let clicked = stack.filter(|_| is_stack_clicked);
    let clicked = clicked.map(|stack| Action::Stack(stack.id));
    respond(ui, app, id, &response, clicked, action);
}

/// Around a selected picture, on its edge. The dark line inside it keeps it apart from
/// any photo. It is thick around the focused one.
fn paint_line(
    painter: &Painter,
    picture: Rect,
    is_selected: bool,
    is_focused: bool,
    is_hovered: bool,
) {
    let (width, color) = match (is_selected, is_focused, is_hovered) {
        (true, true, _) => (4.0, theme::ACCENT),
        (true, false, _) => (1.5, theme::ACCENT),
        (false, _, true) => (1.0, Color32::from_gray(0xe0)),
        (false, _, false) => return,
    };
    let line = |rect, width, color| {
        let stroke = Stroke::new(width, color);
        painter.rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Inside);
    };
    line(picture.shrink(width), 1.0, Color32::from_black_alpha(0xc0));
    line(picture, width, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_never_cut_off_or_distorted() {
        let room = Rect::from_min_size(pos2(10.0, 20.0), vec2(150.0, 100.0));
        assert_eq!(picture_in(room, vec2(512.0, 341.0)), room, "only rounding");
        for shape in [vec2(341.0, 512.0), vec2(512.0, 100.0), vec2(300.0, 300.0)] {
            let picture = picture_in(room, shape);
            assert!(room.contains_rect(picture));
            assert_eq!(picture.center(), room.center());
            assert!((picture.aspect_ratio() - shape.x / shape.y).abs() < 0.01);
        }
    }
}
