//! What the window shows. Each part draws from [`CullerApp`] and changes it.

pub mod details;
mod folders;
pub mod grid;
mod loupe;
mod marks;
mod status;
mod toolbar;

use eframe::egui::{self, CentralPanel, Frame, Margin, Panel, RichText, Ui, vec2};

use crate::app::{CullerApp, Mode};
use crate::settings::{DETAILS_WIDTHS, FOLDERS_WIDTHS};
use crate::theme;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(8, 5));
    Panel::top("toolbar")
        .frame(bar)
        .show(ui, |ui| toolbar::show(ui, app));
    Panel::bottom("status")
        .frame(bar)
        .show(ui, |ui| status::show(ui, app));
    status::problems(ui, app, bar);

    let side = Frame::new().fill(theme::PANEL);
    let mut is_shown = app.settings.shows_folders;
    let panel = Panel::left("folders")
        .frame(side)
        .default_size(app.settings.folders_width)
        .size_range(FOLDERS_WIDTHS)
        .show_collapsible(ui, &mut is_shown, |ui| folders::show(ui, app));
    if let Some(panel) = panel.filter(|_| is_shown && app.settings.shows_folders) {
        app.settings.folders_width = settled(panel.response.rect.width(), FOLDERS_WIDTHS);
    }
    app.settings.shows_folders = is_shown;

    let mut is_shown = app.settings.shows_details;
    let panel = Panel::right("details")
        .frame(side)
        .default_size(app.settings.details_width)
        .size_range(DETAILS_WIDTHS)
        .show_collapsible(ui, &mut is_shown, |ui| details::show(ui, app));
    if let Some(panel) = panel.filter(|_| is_shown && app.settings.shows_details) {
        app.settings.details_width = settled(panel.response.rect.width(), DETAILS_WIDTHS);
    }
    app.settings.shows_details = is_shown;

    let photos = Frame::new().fill(theme::GRID);
    CentralPanel::default()
        .frame(photos)
        .show(ui, |ui| photos_or_message(ui, app));
    status::quit_dialog(ui, app);
}

/// A width worth remembering: whole points, within the limits.
fn settled(width: f32, range: std::ops::RangeInclusive<f32>) -> f32 {
    width.round().clamp(*range.start(), *range.end())
}

fn photos_or_message(ui: &mut Ui, app: &mut CullerApp) {
    let Some(folder) = &app.settings.last_folder else {
        let text = "Choose one on the left. Its photos appear here.";
        return message(ui, "No folder is open", text);
    };
    let folder = crate::tree::name(folder);
    if app.library.photos().is_empty() {
        if let Some(fault) = app.library.fault() {
            let text = status::with_hint(fault);
            return message(ui, "This folder cannot be shown", &text);
        }
        if !app.is_listed() {
            return message(
                ui,
                "Loading…",
                &format!("Looking for photos in “{folder}”."),
            );
        }
        let text = if app.settings.include_subfolders {
            format!("There are no photos in “{folder}” or its subfolders.")
        } else {
            format!("There are no photos in “{folder}” itself. Subfolders are not included.")
        };
        return message(ui, "No photos here", &text);
    }
    if app.selection.visible().is_empty() {
        let count = status::count(app.library.photos().len());
        let text = format!("The folder “{folder}” has {count} photos.");
        message(ui, "No photos match the filter", &text);
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            if ui.button("Clear filter").clicked() {
                app.filter = Default::default();
                app.view_changed();
            }
        });
        return;
    }
    match app.mode {
        Mode::Grid => grid::show(ui, app),
        Mode::Loupe => loupe::show(ui, app),
    }
}

/// A heading and a sentence where the photos would be.
fn message(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space((ui.available_height() * 0.38).max(20.0));
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width().min(440.0));
        ui.spacing_mut().item_spacing = vec2(0.0, 8.0);
        ui.label(RichText::new(title).heading().color(theme::TEXT));
        ui.add(egui::Label::new(RichText::new(text).color(theme::WEAK_TEXT)).wrap());
    });
}
