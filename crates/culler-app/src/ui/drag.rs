//! What is seen of photos being dragged: a plate at the pointer that says what
//! would happen, and a frame around the folder where it would.

use eframe::egui::{
    Color32, CornerRadius, CursorIcon, Id, LayerId, Order, Painter, Rect, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, vec2,
};

use crate::app::CullerApp;
use crate::theme;

const PADDING: f32 = 9.0;
const HEIGHT: f32 = 26.0;
const RADIUS: CornerRadius = CornerRadius::same(5);

pub fn show(ui: &mut Ui, app: &CullerApp) {
    let ctx = &ui.ctx().clone();
    let Some(plate) = app.drag_plate(ctx) else {
        return;
    };
    ctx.set_cursor_icon(match (plate.is_refused, plate.is_copy) {
        (true, _) => CursorIcon::NotAllowed,
        (false, true) => CursorIcon::Copy,
        (false, false) => CursorIcon::Grabbing,
    });
    let text = ui
        .painter()
        .layout_no_wrap(plate.text.clone(), theme::body(), Color32::WHITE);
    // Clear of the pointer, and below the plate of the system if there is one.
    let beside = vec2(14.0, if plate.is_out { 42.0 } else { 14.0 });
    let size = vec2(text.size().x + 2.0 * PADDING, HEIGHT);
    let window = ctx.content_rect().shrink(4.0);
    let room = Rect::from_min_max(window.min, (window.max - size).max(window.min));
    let rect = Rect::from_min_size(room.clamp(plate.at + beside), size);

    let layer = LayerId::new(Order::Tooltip, Id::unique("dragged photos"));
    let mut above = ui.new_child(UiBuilder::new().layer_id(layer).max_rect(rect));
    above.set_clip_rect(ctx.content_rect());
    let painter = above.painter();
    painter.rect_filled(rect, RADIUS, Color32::from_black_alpha(225));
    let color = match plate.is_refused {
        true => theme::FAINT,
        false => theme::ACCENT,
    };
    painter.rect_stroke(rect, RADIUS, Stroke::new(1.0, color), StrokeKind::Inside);
    painter.galley(rect.center() - text.size() / 2.0, text, Color32::WHITE);
    let node = above.interact(rect, above.scope_id().with("plate"), Sense::hover());
    node.widget_info(|| WidgetInfo::labeled(Role::Label, true, &plate.text));
}

/// Marks a folder that takes the photos if they are let go now.
pub fn mark_target(painter: &Painter, rect: Rect) {
    painter.rect_filled(rect, RADIUS, theme::ACCENT.gamma_multiply(0.18));
    let stroke = Stroke::new(2.0, theme::ACCENT);
    painter.rect_stroke(rect, RADIUS, stroke, StrokeKind::Inside);
}
