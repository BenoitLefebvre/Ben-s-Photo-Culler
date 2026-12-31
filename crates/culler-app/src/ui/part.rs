//! The rectangle in the preview around the part of the photo that is on screen in
//! the loupe.

use culler_core::PhotoId;
use eframe::egui::{
    Color32, CornerRadius, CursorIcon, Painter, PointerButton, Pos2, Rect, Role, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};

use crate::app::{CullerApp, Mode};
use crate::zoom::View;

/// It gets no smaller, so that it can be seen and grabbed.
const LEAST: f32 = 14.0;

/// `preview` is where all of the photo is drawn.
pub fn show(ui: &Ui, app: &mut CullerApp, painter: &Painter, id: PhotoId, preview: Rect) {
    let node = |name: &str, rect| {
        let response = ui.interact(rect, ui.scope_id().with(name), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, name));
    };
    node("Preview", preview);
    // Before the size of the photo is known, the loupe can only guess.
    let is_known = app.library.framing(id).is_some() || app.library.has_metadata_answer(id);
    let is_shown = app.mode != Mode::Grid && app.loupe.photo == Some(id) && is_known;
    let view = app.loupe.view.filter(|view| is_shown && !view.is_fit());
    let Some(mut view) = view else {
        app.loupe.grabbed = None;
        return;
    };
    // It may reach a little beyond a narrow photo.
    let reach = preview.union(rectangle(&view, preview));
    let response = ui.interact(reach, ui.scope_id().with("part"), Sense::DRAG);
    let pointer = response.interact_pointer_pos();
    if response.drag_started_by(PointerButton::Primary)
        && !app.is_dismissing
        && let Some(at) = pointer
    {
        let middle = preview.min + view.center() * preview.size();
        let is_inside = rectangle(&view, preview).contains(at);
        app.loupe.grabbed = Some(if is_inside { middle - at } else { Vec2::ZERO });
    }
    if !response.dragged_by(PointerButton::Primary) {
        app.loupe.grabbed = None;
    }
    // From where the pointer is, not from how far it moved: beyond an edge, the
    // rectangle waits until it is back.
    if let (Some(grabbed), Some(at)) = (app.loupe.grabbed, pointer) {
        let before = view;
        view = view.moved_to((at + grabbed - preview.min) / preview.size());
        app.move_view(&before, &view);
    }
    let place = rectangle(&view, preview);
    let icon = match response.hover_pos() {
        _ if app.loupe.grabbed.is_some() => Some(CursorIcon::Grabbing),
        Some(at) if place.contains(at) => Some(CursorIcon::Grab),
        Some(_) => Some(CursorIcon::PointingHand),
        None => None,
    };
    if let Some(icon) = icon {
        ui.ctx().set_cursor_icon(icon);
    }
    node("Zoomed area", place);
    // Light between two dark lines, to be seen on any photo.
    let dark = Stroke::new(3.5, Color32::from_black_alpha(170));
    painter.rect_stroke(place, CornerRadius::ZERO, dark, StrokeKind::Inside);
    let light = Stroke::new(1.5, Color32::WHITE);
    let inner = place.shrink(1.0);
    painter.rect_stroke(inner, CornerRadius::ZERO, light, StrokeKind::Inside);
}

fn rectangle(view: &View, preview: Rect) -> Rect {
    let visible = view.visible();
    let at = |part: Pos2| preview.min + part.to_vec2() * preview.size();
    let exact = Rect::from_min_max(at(visible.min), at(visible.max));
    let size = exact.size().max(Vec2::splat(LEAST));
    // Inside the preview, unless that is narrower.
    let room = (preview.size() - size).max(Vec2::ZERO) / 2.0;
    let middle = preview.center();
    let center = exact.center().clamp(middle - room, middle + room);
    Rect::from_center_size(center, size)
}
