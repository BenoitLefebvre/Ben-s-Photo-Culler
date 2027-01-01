//! The bar over the photo: zoom, look and full screen.

use culler_develop::{Badge, badge};
use eframe::egui::containers::menu::MenuButton;
use eframe::egui::{
    Align, Area, Button, ComboBox, Frame, Id, Label, Layout, Margin, Order, Popup, Rect, RichText,
    Role, Sense, Stroke, Ui, WidgetInfo, vec2,
};

use super::{burst, marks, photo_menu, rating};
use crate::app::{CullerApp, Mode};
use crate::command::Command;
use crate::library::Look;
use crate::theme;
use crate::zoom::{DefaultZoom, View};

/// How near the pointer has to come to the upper edge in full screen. Little, as
/// the bar covers a part of the photo.
const EDGE: f32 = 24.0;
/// How far it may go from there before the bar leaves. As far as the menu bar and
/// the title that macOS brings out there, which hide this bar at first.
const STAY: f32 = 70.0;

pub fn percent(factor: f32) -> String {
    format!("{:.0}%", factor * 100.0)
}

/// How large the photo is shown.
pub fn zoom_text(view: &View) -> String {
    let percent = percent(view.factor());
    match view.is_fit() {
        true => format!("Fit, {percent}"),
        false => percent,
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    ui.horizontal_wrapped(|ui| controls(ui, app));
}

/// The bar in full screen, with what the panels say otherwise. It stays while
/// the pointer is on it or one of its menus is open.
pub fn show_at_edge(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    let id = Id::unique("bar in full screen");
    let height: f32 = ui.data(|data| data.get_temp(id)).unwrap_or(0.0);
    let pointer = ui.ctx().pointer_hover_pos();
    let is_open = height > 0.0;
    // The system's own bar comes at the same time, above it.
    let covers = app.title_bar.covers;
    let reach = match is_open {
        true => covers + STAY.max(height),
        false => EDGE,
    };
    // Moving the photo up there is no wish for the bar.
    let is_dragging = !is_open && ui.input(|input| input.pointer.any_down());
    let is_near = !is_dragging && pointer.is_some_and(|at| at.y < rect.top() + reach);
    let has_menu = is_open && Popup::is_any_open(ui.ctx());
    if !is_near && !has_menu {
        ui.data_mut(|data| data.insert_temp(id, 0.0_f32));
        return;
    }
    let shown = Area::new(id.with("area"))
        .order(Order::Middle)
        .movable(false)
        .sense(Sense::hover())
        .fixed_pos(rect.min + vec2(0.0, covers))
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let frame = Frame::new()
                .fill(theme::PANEL)
                .inner_margin(Margin::symmetric(12, 8));
            frame.show(ui, |ui| {
                ui.set_width((rect.width() - 24.0).max(0.0));
                ui.horizontal_wrapped(|ui| {
                    about_photo(ui, app);
                    ui.separator();
                    controls(ui, app);
                });
            });
        });
    let height = shown.response.rect.height();
    ui.data_mut(|data| data.insert_temp(id, height));
}

fn about_photo(ui: &mut Ui, app: &mut CullerApp) {
    let Some(id) = app.selection.focused() else {
        return;
    };
    if let Some(photo) = app.photo(id) {
        ui.label(crate::tree::name(&photo.primary));
    }
    rating::show(ui, app, id, &[id]);
}

fn controls(ui: &mut Ui, app: &mut CullerApp) {
    zoom(ui, app);
    ui.separator();
    look(ui, app);
    ui.separator();
    inspection(ui, app);
    counters(ui, app);
    ui.separator();
    full_screen(ui, app);
    photo_menu::button(ui, app);
}

/// Keeps what belongs together, about this wide, in one row.
fn group(ui: &mut Ui, width: f32, contents: impl FnOnce(&mut Ui)) {
    let row = Layout::left_to_right(Align::Center);
    ui.allocate_ui_with_layout(vec2(width, 22.0), row, contents);
}

fn zoom(ui: &mut Ui, app: &mut CullerApp) {
    let text = app.loupe_view().map_or(String::new(), zoom_text);
    // Always as wide, so that nothing beside it moves while zooming.
    let (rect, response) = ui.allocate_exact_size(vec2(62.0, 22.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("Zoom: {text}")));
    ui.painter().text(
        rect.left_center(),
        eframe::egui::Align2::LEFT_CENTER,
        text,
        theme::body(),
        theme::TEXT,
    );
    response.on_hover_text("100% is one pixel of the photo for each on the screen");

    group(ui, 152.0, |ui| {
        ui.label(RichText::new("Default zoom").color(theme::WEAK_TEXT));
        let default = &mut app.settings.default_zoom;
        ComboBox::from_id_salt("default zoom")
            .width(56.0)
            .selected_text(default.name())
            .show_ui(ui, |ui| {
                for choice in DefaultZoom::ALL {
                    ui.selectable_value(default, choice, choice.name());
                }
            })
            .response
            .on_hover_text(
                "How far a click on the photo or the key Z zooms in. Scroll for any zoom.",
            );
    });
    if app.mode == Mode::Compare {
        // There is no next photo.
        return;
    }
    ui.checkbox(&mut app.settings.keeps_zoom, "Keep zoom")
        .on_hover_text("Show the same part of the next photo, just as large");
}

fn look(ui: &mut Ui, app: &mut CullerApp) {
    let mut wanted = app.look;
    group(ui, 124.0, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.selectable_value(&mut wanted, Look::Edited, "Edited")
            .on_hover_text("With the edits from Camera Raw or Lightroom (O)");
        ui.selectable_value(&mut wanted, Look::Original, "Original")
            .on_hover_text(
                "Without the edits: close to the camera's own picture, with the crop (O)",
            );
    });
    if wanted != app.look {
        app.run(Command::ToggleLook);
    }
    let photo = app.selection.focused().and_then(|id| app.photo(id));
    let badge = photo.map_or(Badge::None, |photo| badge(photo.xmp.develop.as_ref()));
    let text = match badge {
        Badge::None => "No edits",
        _ if app.look == Look::Original => "Edits not shown",
        badge => badge_text(badge),
    };
    // In one piece, also at the end of a row.
    ui.add(Label::new(RichText::new(text).color(theme::WEAK_TEXT)).extend());
}

fn inspection(ui: &mut Ui, app: &mut CullerApp) {
    group(ui, 130.0, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (is_on, text, tip, command) in [
            (
                app.settings.shows_focus,
                "Focus",
                "Mark where the camera focused (A). Shift+A zooms there.",
                Command::ToggleFocus,
            ),
            (
                app.settings.shows_warnings,
                "Warnings",
                "Mark what is pure white or pure black (W)",
                Command::ToggleWarnings,
            ),
        ] {
            let button = ui.selectable_label(is_on, text).on_hover_text(tip);
            if button.clicked() {
                app.run(command);
            }
        }
    });
}

/// The menu for the numbers on the photo.
fn counters(ui: &mut Ui, app: &mut CullerApp) {
    if app.mode == Mode::Compare {
        // There are none.
        return;
    }
    // Without a ground of its own, or it looks like a chosen button beside it.
    let menu = ui.next_auto_id().with("popup");
    let is_open = Popup::is_id_open(ui.ctx(), menu);
    let button = Button::new("Counters").frame_when_inactive(is_open);
    let (button, _) = MenuButton::from_button(button)
        .config(photo_menu::stays_open())
        .ui(ui, |ui| burst::options(ui, app));
    // After a click, a key is for the photos again.
    if button.clicked() {
        button.surrender_focus();
    }
}

/// What the mark of an edited photo says.
pub fn badge_text(badge: Badge) -> &'static str {
    match badge {
        Badge::None => "",
        Badge::Approx => "Edited (approx.)",
        Badge::Partial => "Edited (partial)",
    }
}

fn full_screen(ui: &mut Ui, app: &mut CullerApp) {
    let is_on = app.is_full_screen();
    let text = match is_on {
        true => "Leave full screen (F or Esc)",
        false => "Full screen (F)",
    };
    let button = marks::button(
        ui,
        vec2(28.0, 22.0),
        text,
        false,
        |painter, center, color| {
            marks::full_screen(painter, center, is_on, Stroke::new(1.5, color));
        },
    );
    if button.clicked() {
        app.run(Command::ToggleFullScreen);
    }
    if app.is_comparing() {
        // That is about the loupe.
        return;
    }
    ui.checkbox(&mut app.settings.opens_full_screen, "Open in full screen")
        .on_hover_text("Space shows a photo in full screen at once");
}
