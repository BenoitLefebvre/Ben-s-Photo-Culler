//! How photos are shown: the buttons in the toolbar for the focus point, the
//! warnings and the look.

use eframe::egui::{
    Button, Color32, Context, Painter, PointerButton, Popup, Pos2, Sense, Shape, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use super::{filter_bar, marks, stacks};
use crate::app::CullerApp;
use crate::command::Command;
use crate::library::Look;
use crate::theme;

const BUTTON: f32 = 26.0;
const MENU: f32 = 14.0;
/// Closer together than others, since they are one group.
const BESIDE: f32 = 2.0;

/// What the buttons take of the toolbar.
pub fn room(ctx: &Context) -> f32 {
    match stacks::has_two(ctx) {
        true => 3.0 * BUTTON + 2.0 * BESIDE,
        false => BUTTON + BESIDE + MENU,
    }
}

/// From right to left, as this is at the right end of the toolbar. In a narrow
/// window the last two are in a menu.
pub fn buttons(ui: &mut Ui, app: &mut CullerApp) {
    let space = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = BESIDE;
    let has_warnings = app.inspection.shows_warnings;
    let is_original = app.look == Look::Original;
    if stacks::has_two(ui.ctx()) {
        let tip = "Show the photos without edits (O)";
        if button(ui, app, "Original look", tip, is_original, look) {
            app.run(Command::ToggleLook);
        }
        let tip = "Mark what is pure white or pure black (W)";
        if button(ui, app, "Exposure warnings", tip, has_warnings, warnings) {
            app.run(Command::ToggleWarnings);
        }
    } else {
        menu(ui, app, has_warnings, is_original);
    }
    let tip = "Mark where the camera focused (A)";
    let is_on = app.inspection.shows_focus;
    let draw = |painter: &Painter, at, is_on, color| {
        let color = if is_on { theme::FOCUS } else { color };
        marks::focus_frame(painter, at, color);
    };
    if button(ui, app, "Focus point", tip, is_on, draw) {
        app.run(Command::ToggleFocus);
    }
    ui.spacing_mut().item_spacing.x = space;
}

fn button(
    ui: &mut Ui,
    app: &CullerApp,
    name: &str,
    tip: &str,
    is_on: bool,
    draw: impl FnOnce(&Painter, Pos2, bool, Color32),
) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(BUTTON, 22.0), Sense::click());
    marks::finish_button(ui, rect, &response, name, is_on, |painter, at, color| {
        draw(painter, at, is_on, color);
    });
    filter_bar::is_clicked(app, &response.on_hover_text(tip))
}

fn menu(ui: &mut Ui, app: &mut CullerApp, has_warnings: bool, is_original: bool) {
    let name = "More ways to show the photos";
    let is_on = has_warnings || is_original;
    let more = marks::button(ui, vec2(MENU, 22.0), name, is_on, |painter, at, color| {
        let color = if is_on { theme::ACCENT } else { color };
        marks::chevron(painter, at, true, color);
    });
    // After a click, a key is for the photos again.
    if more.clicked_by(PointerButton::Primary) {
        more.surrender_focus();
    }
    Popup::menu(&more).show(|ui| {
        ui.set_width(230.0);
        for (text, key, is_on, command) in [
            (
                "Mark pure white and pure black",
                "W",
                has_warnings,
                Command::ToggleWarnings,
            ),
            ("Show without edits", "O", is_original, Command::ToggleLook),
        ] {
            let item = Button::selectable(is_on, text).shortcut_text(key);
            if ui.add(item).clicked() {
                app.run(command);
            }
        }
    });
}

/// A square of two halves. They have the colors of the marks while these are on.
fn warnings(painter: &Painter, center: Pos2, is_on: bool, color: Color32) {
    let at = |x: f32, y: f32| pos2(center.x + x * 5.5, center.y + y * 5.5);
    let half = |corner: Pos2, color| {
        let points = vec![at(-1.0, 1.0), corner, at(1.0, -1.0)];
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    };
    if is_on {
        half(at(-1.0, -1.0), theme::PURE_WHITE);
        half(at(1.0, 1.0), theme::PURE_BLACK);
        return;
    }
    half(at(1.0, 1.0), color);
    let square = eframe::egui::Rect::from_min_max(at(-1.0, -1.0), at(1.0, 1.0));
    painter.rect_stroke(square, 0.0, Stroke::new(1.2, color), StrokeKind::Inside);
}

/// The sign for edits, struck out while the photos are shown without them.
fn look(painter: &Painter, center: Pos2, is_original: bool, color: Color32) {
    let color = if is_original { theme::ACCENT } else { color };
    marks::edited(painter, center, 6.5, color, false);
    if is_original {
        let line = [center + vec2(-6.0, 6.5), center + vec2(6.0, -6.5)];
        painter.line_segment(line, Stroke::new(4.0, theme::SELECTED));
        painter.line_segment(line, Stroke::new(1.6, color));
    }
}
