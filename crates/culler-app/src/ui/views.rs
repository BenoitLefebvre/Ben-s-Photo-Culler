//! The controls at the bottom that say how the photos are shown.

use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Sense, Separator, Stroke, StrokeKind, Ui, vec2,
};

use super::marks;
use crate::app::CullerApp;

/// In a narrower window, words at the bottom would take the room of the numbers
/// while files are being moved. It is not measured, so that nothing moves when that
/// begins.
const ROOM_FOR_WORDS: f32 = 1400.0;

pub fn has_words(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() >= ROOM_FOR_WORDS
}

/// From right to left, as this is at the right end of the bar.
pub fn controls(ui: &mut Ui, app: &mut CullerApp) {
    // There is no other view to choose yet.
    marks::button(ui, vec2(26.0, 20.0), "Gallery", true, gallery);
    if !has_words(ui) {
        // Only one of the views is on, but this can be on with each.
        ui.add(Separator::default().spacing(4.0));
    }
    let is_on = &mut app.settings.thumbnails_only;
    let tip = "Show only the pictures, without names and buttons";
    check(ui, is_on, "Thumbnails only", tip, pictures);
}

/// A checkbox, or where words have no room a button with a drawing.
pub fn check(
    ui: &mut Ui,
    is_on: &mut bool,
    name: &str,
    tip: &str,
    draw: impl FnOnce(&Painter, Pos2, Color32),
) {
    if has_words(ui) {
        ui.checkbox(is_on, name).on_hover_text(tip);
        return;
    }
    let size = vec2(26.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    marks::finish_button(ui, rect, &response, name, *is_on, draw);
    if response.clicked() {
        *is_on = !*is_on;
        // The next key is for the photos.
        response.surrender_focus();
    }
    response.on_hover_text(format!("{name}: {tip}"));
}

/// Pictures with a line for the name below each.
fn gallery(painter: &Painter, center: Pos2, color: Color32) {
    for x in [-4.0, 4.0] {
        for y in [-4.5, 3.5] {
            let at = center + vec2(x, y);
            let picture = Rect::from_center_size(at, vec2(6.0, 4.0));
            painter.rect_filled(picture, CornerRadius::ZERO, color);
            let line = Stroke::new(1.0, color);
            painter.hline(picture.x_range(), picture.bottom() + 2.0, line);
        }
    }
}

/// Pictures close together, and nothing else.
fn pictures(painter: &Painter, center: Pos2, color: Color32) {
    for x in [-5.0, 0.0, 5.0] {
        for y in [-3.0, 3.0] {
            let picture = Rect::from_center_size(center + vec2(x, y), vec2(4.0, 5.0));
            painter.rect_filled(picture, CornerRadius::ZERO, color);
        }
    }
}

/// On from one photo to the next.
pub fn advance(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let photo = Rect::from_center_size(center + vec2(5.0, 0.0), vec2(5.0, 9.0));
    painter.rect_stroke(photo, CornerRadius::same(1), stroke, StrokeKind::Middle);
    painter.line_segment([center - vec2(8.0, 0.0), center], stroke);
    let head = [vec2(-3.0, -3.0), vec2(0.0, 0.0), vec2(-3.0, 3.0)];
    painter.line(head.map(|v| center + v).to_vec(), stroke);
}
