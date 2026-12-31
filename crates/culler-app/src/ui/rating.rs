//! Stars, the cross and the labels as buttons, for what is highlighted.

use culler_core::PhotoId;
use culler_xmp::{Label, Rating};
use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, vec2,
};

use super::{grid, marks, status};
use crate::app::CullerApp;
use crate::command::Command;
use crate::theme;

const LABELS: [(Label, u8); 4] = [
    (Label::Red, 6),
    (Label::Yellow, 7),
    (Label::Green, 8),
    (Label::Blue, 9),
];

/// Five stars and the cross.
const STARS: f32 = 5.0 * 20.0 + 22.0;
const SPACE: f32 = 8.0;
const LABELS_WIDTH: f32 = 4.0 * 21.0;

/// Shows the rating and label of `id`. A click does the same as the key: it
/// counts for `targets`, which are those that a key changes.
pub fn show(ui: &mut Ui, app: &mut CullerApp, id: PhotoId, targets: &[PhotoId]) {
    let Some(photo) = app.photo(id) else {
        return;
    };
    let (rating, label) = (photo.xmp.rating, photo.xmp.label.clone());
    let many = (targets.len() > 1).then(|| status::plural(targets.len(), "photo"));
    let mut command = None;
    // Next to the stars if all of them fit there, else in a row of their own.
    let is_wide = ui.available_width() >= STARS + SPACE + LABELS_WIDTH;
    let spacing = std::mem::replace(&mut ui.spacing_mut().item_spacing, vec2(0.0, 4.0));
    ui.horizontal_wrapped(|ui| {
        ui.scope(|ui| command = stars(ui, app, rating, targets, many.as_deref()));
        if is_wide {
            ui.add_space(SPACE);
            command = command
                .take()
                .or(labels(ui, label.as_ref(), many.as_deref()));
        }
    });
    if !is_wide {
        ui.horizontal_wrapped(|ui| {
            command = command
                .take()
                .or(labels(ui, label.as_ref(), many.as_deref()));
        });
    }
    ui.spacing_mut().item_spacing = spacing;
    // What was clicked is what the last frame showed.
    if let Some(command) = command.filter(|_| !app.is_dismissing) {
        match app.is_focus_seen() {
            true => app.run(command),
            false => app.say_too_early("A click", "Click"),
        }
    }
}

fn stars(
    ui: &mut Ui,
    app: &CullerApp,
    rating: Option<Rating>,
    targets: &[PhotoId],
    many: Option<&str>,
) -> Option<Command> {
    let mut command = None;
    let stars = match rating {
        Some(Rating::Stars(stars)) => stars,
        _ => 0,
    };
    for star in 1..=5 {
        let mark = Rating::Stars(star);
        let result = app.or_clear(targets, mark);
        let text = grid::mark_text(mark, result, many);
        let size = vec2(20.0, 22.0);
        let button = button(ui, size, &text, false, |painter, center, color| {
            if star <= stars {
                marks::star(painter, center, 7.5, theme::TEXT);
            } else {
                marks::empty_star(painter, center, 7.5, color);
            }
        });
        if is_clicked(&button) {
            let Rating::Stars(stars) = result else {
                continue;
            };
            command = Some(Command::Rate(stars));
        }
    }
    let is_rejected = rating == Some(Rating::Rejected);
    let result = app.or_clear(targets, Rating::Rejected);
    let text = grid::mark_text(Rating::Rejected, result, many);
    let size = vec2(22.0, 22.0);
    let button = button(ui, size, &text, is_rejected, |painter, center, color| {
        let width = if is_rejected { 2.2 } else { 1.5 };
        marks::cross(painter, center, 7.0, Stroke::new(width, color));
    });
    if is_clicked(&button) {
        command = Some(Command::ToggleReject);
    }
    command
}

fn labels(ui: &mut Ui, current: Option<&Label>, many: Option<&str>) -> Option<Command> {
    ui.spacing_mut().item_spacing.x = 1.0;
    let mut command = None;
    for (label, key) in LABELS {
        let is_set = current == Some(&label);
        let name = theme::label_name(&label);
        let of = many.map_or(String::new(), |many| format!(" for {many}"));
        let text = format!("{name} label{of} ({key})");
        let size = vec2(20.0, 22.0);
        let button = button(ui, size, &text, false, |painter, center, _| {
            let square = Rect::from_center_size(center, vec2(12.0, 12.0));
            marks::label(painter, square, &label);
            if is_set {
                let stroke = Stroke::new(1.5, theme::TEXT);
                let ring = square.expand(2.5);
                painter.rect_stroke(ring, CornerRadius::same(3), stroke, StrokeKind::Middle);
            }
        });
        if is_clicked(&button) {
            command = Some(Command::ToggleLabel(label));
        }
    }
    // One that has no button here.
    let is_other = |label: &&Label| !LABELS.iter().any(|(known, _)| known == *label);
    if let Some(label) = current.filter(is_other) {
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 22.0), Sense::hover());
        let square = Rect::from_center_size(rect.center(), vec2(12.0, 12.0));
        marks::label(ui.painter(), square, label);
        ui.add_space(4.0);
        ui.label(theme::label_name(label));
    }
    command
}

/// Its name says that it is not the one on the thumbnail, for those who hear it
/// only. The tooltip does not need to.
fn button(
    ui: &mut Ui,
    size: Vec2,
    text: &str,
    is_selected: bool,
    draw: impl FnOnce(&Painter, Pos2, Color32),
) -> Response {
    let button = marks::button(ui, size, text, is_selected, draw);
    let name = format!("{text} in the details");
    button.widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, &name));
    button
}

/// The second click of a double click would take back the first, or rate the
/// photo that came after it.
fn is_clicked(button: &Response) -> bool {
    button.clicked() && !button.double_clicked() && !button.triple_clicked()
}
