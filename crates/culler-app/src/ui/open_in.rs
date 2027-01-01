//! What there is to say about photos on their way to another app.

use eframe::egui::{
    Align2, Area, Color32, CornerRadius, Frame, Id, Label, Margin, Modal, Order, Panel, Rect,
    RichText, Sense, Stroke, Ui, vec2,
};

use super::{marks, status};
use crate::app::CullerApp;
use crate::quit::Quit;
use crate::theme;

/// How wide the problems get in full screen.
const WIDTH: f32 = 520.0;
/// Room for the bar of the loupe above them, which can have two rows.
const BELOW_BAR: f32 = 76.0;

/// What went wrong stays on screen until it is closed.
pub fn problems(ui: &mut Ui, app: &mut CullerApp, frame: Frame) {
    if !app.open_in.problems.is_empty() {
        let panel = Panel::bottom("problems with other apps").frame(frame);
        panel.show(ui, |ui| list(ui, app));
    }
}

/// The same over the photo, in full screen.
pub fn problems_over(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    if app.open_in.problems.is_empty() {
        return;
    }
    let frame = Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, Color32::from_gray(0x4a)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(12, 7));
    Area::new(Id::unique("problems with other apps, in full screen"))
        .order(Order::Middle)
        .movable(false)
        // A click beside the button reaches no photo either.
        .sense(Sense::CLICK)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(rect.center_top() + vec2(0.0, BELOW_BAR))
        .constrain_to(rect)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            ui.set_max_width((rect.width() - 24.0).clamp(0.0, WIDTH));
            frame.show(ui, |ui| list(ui, app));
        });
}

fn list(ui: &mut Ui, app: &mut CullerApp) {
    let mut closed = None;
    for (index, text) in app.open_in.problems.iter().enumerate() {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
            marks::warning(ui.painter(), rect.center(), 6.5, theme::TEXT);
            let size = vec2(18.0, 18.0);
            let room = ui.available_width() - size.x - ui.spacing().item_spacing.x;
            ui.scope(|ui| {
                ui.set_max_width(room);
                ui.add(Label::new(text).wrap());
            });
            let name = "Close this message";
            let button = marks::button(ui, size, name, false, |painter, at, color| {
                marks::cross(painter, at, 6.0, Stroke::new(1.5, color));
            });
            // Not the second click of two: the first may have moved it there.
            if button.clicked() && !app.is_dismissing {
                button.surrender_focus();
                closed = Some(index);
            }
        });
    }
    if let Some(index) = closed {
        app.open_in.problems.remove(index);
        app.note_closed(ui.ctx());
        ui.request_discard("a problem has gone");
    }
}

/// What the app waits for before it quits. Once the ratings are saved, that can be
/// photos.
pub fn quit_dialog(ui: &mut Ui, app: &mut CullerApp) {
    let is_waiting = matches!(app.quit, Quit::Saving { .. } | Quit::AskUnsaved { .. });
    if !is_waiting || app.library.pending_saves() > 0 {
        return status::quit_dialog(ui, app);
    }
    let frame = Frame::popup(ui.style()).inner_margin(18);
    let modal = Modal::new(Id::unique("quit")).frame(frame);
    modal.show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        ui.heading("Opening photos…");
        let is_late = matches!(app.quit, Quit::AskUnsaved { .. });
        let text = match is_late {
            false => "The app closes when the other app has them.",
            true => {
                "This takes long. Maybe a drive does not answer. If you quit now, these photos are \
                 not opened."
            }
        };
        ui.add(Label::new(RichText::new(text).color(theme::WEAK_TEXT)).wrap());
        ui.add_space(8.0);
        if is_late {
            ui.horizontal(|ui| status::quit_buttons(ui, app));
        } else if ui.button("Do not quit").clicked() {
            app.quit = Quit::No;
        }
    });
}
