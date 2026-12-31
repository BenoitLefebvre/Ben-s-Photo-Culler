//! The controls at the bottom that say how the photos are shown.

use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Role, Sense, Separator, Slider, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::settings::{STRIP_SIZES, THUMBNAIL_SIZES, View};

/// In a narrower window, words at the bottom would take the room of the numbers
/// while files are being moved. It is not measured, so that nothing moves when that
/// begins.
const ROOM_FOR_WORDS: f32 = 1400.0;

type Drawing = fn(&Painter, Pos2, Color32);

pub fn has_words(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() >= ROOM_FOR_WORDS
}

/// The slider, for the thumbnails of the view that is chosen.
pub fn size(ui: &mut Ui, app: &mut CullerApp) {
    let name = "Size of the thumbnails";
    let settings = &mut app.settings;
    let (size, sizes) = match settings.view {
        View::Gallery => (&mut settings.thumbnail_size, THUMBNAIL_SIZES),
        View::Filmstrip => (&mut settings.strip_size, STRIP_SIZES),
    };
    let slider = ui.add(Slider::new(size, sizes).show_value(false));
    let size = f64::from(*size);
    slider.widget_info(|| WidgetInfo::slider(true, size, name));
    if slider.on_hover_text(name).changed() {
        app.hold_focus();
    }
}

/// From right to left, as this is at the right end of the bar.
pub fn controls(ui: &mut Ui, app: &mut CullerApp) {
    let views: [(View, &str, Drawing); 2] = [
        (View::Filmstrip, "Filmstrip", filmstrip),
        (View::Gallery, "Gallery", gallery),
    ];
    for (view, name, draw) in views {
        let is_on = app.settings.view == view;
        let button = marks::button(ui, vec2(26.0, 20.0), name, is_on, draw);
        if button.clicked() {
            // The next key is for the photos.
            button.surrender_focus();
            if !app.is_dismissing {
                app.show_view(view);
            }
        }
    }
    if !has_words(ui) {
        // Only one of the views is on, but this can be on with each.
        ui.add(Separator::default().spacing(8.0));
    }
    let was_on = app.settings.thumbnails_only;
    let is_on = &mut app.settings.thumbnails_only;
    let tip = "Show only the pictures, without names and buttons";
    check(ui, is_on, "Thumbnails only", tip, pictures);
    if app.settings.thumbnails_only != was_on {
        // The cells have another height.
        app.hold_focus();
    }
}

/// A checkbox. Where words have no room, a drawing takes the place of its name.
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
    let (rect, response) = ui.allocate_exact_size(vec2(38.0, 20.0), Sense::click());
    if response.clicked() {
        *is_on = !*is_on;
        // The next key is for the photos.
        response.surrender_focus();
    }
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *is_on, name));
    let look = *ui.style().interact(&response);
    let painter = ui.painter();
    let center = rect.left_center() + vec2(9.0, 0.0);
    let square = Rect::from_center_size(center, Vec2::splat(ui.spacing().icon_width));
    painter.rect(
        square,
        look.corner_radius,
        look.bg_fill,
        look.bg_stroke,
        StrokeKind::Inside,
    );
    if *is_on {
        let hook = [vec2(-3.5, 0.0), vec2(-1.0, 3.0), vec2(3.5, -3.0)];
        painter.line(hook.map(|v| center + v).to_vec(), look.fg_stroke);
    }
    draw(painter, center + vec2(18.0, 0.0), look.fg_stroke.color);
    marks::focus_ring(ui, rect, &response);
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

/// A large picture above a row of small ones.
fn filmstrip(painter: &Painter, center: Pos2, color: Color32) {
    let large = Rect::from_center_size(center - vec2(0.0, 2.5), vec2(16.0, 8.0));
    painter.rect_filled(large, CornerRadius::ZERO, color);
    for x in [-6.0, 0.0, 6.0] {
        let small = Rect::from_center_size(center + vec2(x, 5.0), vec2(4.0, 3.0));
        painter.rect_filled(small, CornerRadius::ZERO, color);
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
