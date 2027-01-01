//! What the window shows. Each part draws from [`CullerApp`] and changes it.

mod burst;
mod clocks;
mod compare;
pub mod details;
mod display;
mod drag;
mod facts;
mod file_work;
mod files;
pub mod filter_bar;
pub mod folders;
pub mod grid;
mod icon;
mod inspect;
mod loupe;
mod loupe_bar;
mod marks;
mod message;
mod name_bar;
mod new_folder;
mod open_in;
mod part;
mod path_bar;
mod photo_menu;
mod plate;
mod rating;
mod rename;
pub(crate) mod search;
mod shortcuts;
mod stacks;
pub(crate) mod status;
mod tile;
mod toolbar;
mod updates;
mod view;
mod views;

use std::ops::RangeInclusive;

use eframe::egui::panel::PanelState;
use eframe::egui::{
    self, CentralPanel, Frame, IdSalt, Margin, Panel, RichText, Ui, UiBuilder, vec2,
};

use crate::app::{CullerApp, Mode};
use crate::command::Command;
use crate::library::{Look, STILL_MOVING};
use crate::settings::{DETAILS_WIDTHS, FOLDERS_WIDTHS};
use crate::theme;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    if app.is_full_screen() {
        let rect = ui.max_rect();
        loupe::show_full_screen(ui, app);
        open_in::problems_over(ui, app, rect);
        message::show(ui, app, rect);
        files::show(ui, app);
        photo_menu::question(ui, app);
        shortcuts::show(ui, app);
        open_in::quit_dialog(ui, app);
        return;
    }
    name_bar::show(ui, app);
    let bar = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(8, 5));
    Panel::top("toolbar")
        .frame(bar)
        .show(ui, |ui| toolbar::show(ui, app));
    search::show(ui, app);
    Panel::top("path")
        .frame(bar.inner_margin(Margin::symmetric(8, 3)))
        .show(ui, |ui| path_bar::show(ui, app));
    Panel::bottom("status")
        .frame(bar)
        .show(ui, |ui| status::show(ui, app));
    status::problems(ui, app, bar);
    open_in::problems(ui, app, bar);

    side_panels(ui, app);

    let photos = Frame::new().fill(theme::GRID);
    let shown = CentralPanel::default()
        .frame(photos)
        .show(ui, |ui| photos_or_message(ui, app));
    // In the filmstrip, only over the large photo.
    let place = app.grid.above.take().unwrap_or(shown.response.rect);
    // Where a photo has no room, a message has none either.
    let place = match app.lacks_room {
        true => ui.ctx().content_rect(),
        false => place,
    };
    message::show(ui, app, place);
    // Before the clocks, which can be opened from there: Escape is for them.
    rename::show(ui, app);
    clocks::show(ui, app);
    files::show(ui, app);
    photo_menu::question(ui, app);
    shortcuts::show(ui, app);
    open_in::quit_dialog(ui, app);
    drag::show(ui, app);
}

/// The folders and the details, no wider than leaves room for the photos. If
/// both are too wide, the details give way first. What the user has chosen is
/// remembered all the same, for when there is room again.
fn side_panels(ui: &mut Ui, app: &mut CullerApp) {
    let room = ui.available_width() - grid::least_width(ui);
    let details_least = match app.settings.shows_details {
        true => *DETAILS_WIDTHS.start(),
        false => 0.0,
    };
    let mut is_shown = app.settings.shows_folders;
    let mut width = app.settings.folders_width;
    let limits = limit(FOLDERS_WIDTHS, room - details_least);
    let panel = Panel::left("folders");
    side_panel(
        ui,
        panel,
        "folders",
        limits,
        &mut width,
        &mut is_shown,
        |ui| {
            let panel = ui.max_rect();
            let (upper, lower) = filter_bar::split(app, panel);
            let part = UiBuilder::new().id_salt("folders").max_rect(upper);
            let mut child = ui.new_child(part);
            child.shrink_clip_rect(upper);
            folders::show(&mut child, app);
            if let Some(lower) = lower {
                filter_bar::show(ui, app, panel, lower);
            }
            ui.advance_cursor_after_rect(panel);
        },
    );
    app.settings.folders_width = width;
    app.settings.shows_folders = is_shown;

    let room = ui.available_width() - grid::least_width(ui);
    let mut is_shown = app.settings.shows_details;
    let mut width = app.settings.details_width;
    let limits = limit(DETAILS_WIDTHS, room);
    let panel = Panel::right("details");
    side_panel(
        ui,
        panel,
        "details",
        limits,
        &mut width,
        &mut is_shown,
        |ui| {
            details::show(ui, app);
        },
    );
    app.settings.details_width = width;
    app.settings.shows_details = is_shown;
}

fn limit(range: RangeInclusive<f32>, room: f32) -> RangeInclusive<f32> {
    *range.start()..=room.floor().clamp(*range.start(), *range.end())
}

/// Shows a panel as wide as `wanted`, within `limits`. Only dragging its edge
/// changes `wanted`.
fn side_panel(
    ui: &mut Ui,
    panel: Panel,
    name: &str,
    limits: RangeInclusive<f32>,
    wanted: &mut f32,
    is_shown: &mut bool,
    contents: impl FnOnce(&mut Ui),
) {
    // The panel remembers its width too. That has to be the one it should have
    // now, not the one that the last window size allowed.
    let id = ui.scope_id().with_salt(IdSalt::new(name));
    let width = wanted.clamp(*limits.start(), *limits.end());
    if let Some(mut state) = PanelState::load(ui.ctx(), id) {
        state.outer_rect.max.x = state.outer_rect.min.x + width;
        ui.data_mut(|data| data.insert_persisted(id, state));
    }
    let was_shown = *is_shown;
    let shown = panel
        .frame(Frame::new().fill(theme::PANEL))
        .default_size(width)
        .size_range(limits.clone())
        .show_collapsible(ui, is_shown, contents);
    if let Some(shown) = shown.filter(|_| was_shown && *is_shown) {
        let now = shown.response.rect.width().round();
        if (now - width).abs() > 1.5 {
            *wanted = now.clamp(*limits.start(), *limits.end());
        }
    }
}

fn photos_or_message(ui: &mut Ui, app: &mut CullerApp) {
    let Some(folder) = &app.settings.last_folder else {
        let text = "Choose one on the left. Its photos appear here.";
        return message(ui, "No folder is open", text);
    };
    let folder = crate::tree::name(folder);
    new_folder::on_empty_space(ui, app, ui.max_rect());
    // The filmstrip has none.
    let has_tiles = !app.tiles.is_empty() && !app.is_strip();
    if app.library.photos().is_empty() && !has_tiles {
        // With folders in it, the fault is said elsewhere.
        if let Some(fault) = app.folder_fault().filter(|_| app.tiles.is_empty()) {
            let text = status::with_hint(&fault);
            return message(ui, "This folder cannot be shown", &text);
        }
        if app.library.waits_for_files() {
            let text = format!("The photos in “{folder}” appear when that is done.");
            return message(ui, STILL_MOVING, &text);
        }
        if !app.library.is_listed() {
            return message(
                ui,
                "Loading…",
                &format!("Looking for photos in “{folder}”."),
            );
        }
        let text = if !app.tiles.is_empty() {
            format!("There are no photos in “{folder}”, only folders. The gallery shows them.")
        } else if app.settings.include_subfolders {
            format!("There are no photos in “{folder}” or its subfolders.")
        } else {
            format!("There are no photos and no folders in “{folder}”.")
        };
        return message(ui, "No photos here", &text);
    }
    let has_match = app.library.photos().is_empty() || !app.selection.visible().is_empty();
    let is_not_found = search::finds_nothing(app);
    let no_match = match (app.left_to_measure(), app.undecided()) {
        _ if is_not_found => "No photo has this in its name".to_owned(),
        (0, 0) if app.search.is_on() => "The filter hides what was found".to_owned(),
        (0, 0) => "No photos match the filter".to_owned(),
        (0, left) => format!(
            "No matches yet, {} left to read",
            status::plural(left, "photo")
        ),
        (left, _) => format!(
            "No matches yet, {} left to measure",
            status::plural(left, "photo")
        ),
    };
    let clear = match is_not_found {
        true => "Clear search",
        false => "Clear filter",
    };
    if !has_match && !has_tiles {
        let count = status::plural(app.library.photos().len(), "photo");
        let text = format!("The folder “{folder}” has {count}.");
        message(ui, &no_match, &text);
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            if ui.button(clear).clicked() {
                show_again(app, is_not_found);
            }
        });
        return;
    }
    if !has_match && note(ui, "filtered", &no_match, clear, "Show all photos again") {
        show_again(app, is_not_found);
    }
    let has_note = app.look == Look::Original;
    if has_note
        && note(
            ui,
            "original",
            "Original look, without edits",
            "Show edits",
            "Show the edited look (O)",
        )
    {
        app.run(Command::ToggleLook);
    }
    if app.settings.shows_warnings && app.mode != Mode::Loupe && !app.is_strip() {
        inspect::note(ui, app);
    }
    match app.mode {
        Mode::Grid if app.is_strip() => grid::strip::show(ui, app),
        Mode::Grid => grid::show(ui, app),
        Mode::Loupe => loupe::show(ui, app),
        Mode::Compare => compare::show(ui, app),
    }
}

/// Ends the search or else the filter, whichever hides all photos.
fn show_again(app: &mut CullerApp, is_not_found: bool) {
    if is_not_found {
        app.end_search();
    } else {
        app.filter = Default::default();
        app.view_changed();
    }
}

/// A line above the photos, with a button. True if that was clicked.
fn note(ui: &mut Ui, id: &str, text: &str, button: &str, tip: &str) -> bool {
    let bar = Frame::new()
        .fill(theme::SELECTED)
        .inner_margin(Margin::symmetric(12, 4));
    let panel = Panel::top(IdSalt::new(id)).frame(bar);
    let shown = panel.show(ui, |ui| {
        let line = ui.horizontal(|ui| {
            ui.label(text);
            ui.button(button).on_hover_text(tip).clicked()
        });
        line.inner
    });
    shown.inner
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
