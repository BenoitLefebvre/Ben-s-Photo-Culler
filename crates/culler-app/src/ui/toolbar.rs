//! The bar at the top: filter, order, and the buttons that hide the panels.

use culler_core::SortKey;
use eframe::egui::{Align, ComboBox, Layout, Ui, vec2};

use super::{clocks, filter_bar, inspect, marks, search, stacks};
use crate::app::CullerApp;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let (filter, sort) = (app.filter.clone(), app.sort);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        panel_button(ui, "folders", true, &mut app.settings.shows_folders);
        gap(ui);
        filter_bar::button(ui, app);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            panel_button(ui, "details", false, &mut app.settings.shows_details);
            gap(ui);
            order(ui, app);
            gap(ui);
            stacks::controls(ui, app);
            gap(ui);
            search::button(ui, app);
            // At this end, since "Clear" comes and goes at the other one.
            inspect::button(ui, app);
            gap(ui);
            let rest = Layout::left_to_right(Align::Center);
            ui.with_layout(rest, |ui| filter_bar::active(ui, app));
        });
    });
    if (&filter, sort) != (&app.filter, app.sort) {
        app.view_changed();
    }
}

fn gap(ui: &mut Ui) {
    ui.add_space(4.0);
}

fn panel_button(ui: &mut Ui, name: &str, is_left: bool, is_shown: &mut bool) {
    let verb = if *is_shown { "Hide" } else { "Show" };
    let shown = *is_shown;
    let button = marks::button(
        ui,
        vec2(26.0, 22.0),
        &format!("{verb} the {name}"),
        false,
        |painter, center, color| marks::side_panel(painter, center, is_left, shown, color),
    );
    if button.clicked() {
        *is_shown = !*is_shown;
    }
}

fn choice<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: &str,
    width: f32,
    value: &mut T,
    options: &[(T, &str)],
    more: impl FnOnce(&mut Ui),
) -> eframe::egui::Response {
    let current = options.iter().find(|(option, _)| option == value);
    ComboBox::from_id_salt(id)
        .width(width)
        // So that the menu needs no scroll bar.
        .height(300.0)
        .selected_text(current.map_or("", |(_, text)| text))
        .show_ui(ui, |ui| {
            for (option, text) in options {
                ui.selectable_value(value, *option, *text);
            }
            more(ui);
        })
        .response
}

/// From right to left, as this is at the right end.
fn order(ui: &mut Ui, app: &mut CullerApp) {
    let is_down = app.sort.descending;
    let text = match is_down {
        true => "Descending order. Click for ascending.",
        false => "Ascending order. Click for descending.",
    };
    let button = marks::button(
        ui,
        vec2(22.0, 22.0),
        text,
        false,
        |painter, center, color| {
            marks::arrow(painter, center, is_down, color);
        },
    );
    if button.clicked() {
        app.sort.descending = !is_down;
    }
    let options = [
        (SortKey::Captured, "Capture time"),
        (SortKey::Name, "Name"),
        (SortKey::Rating, "Rating"),
        (SortKey::Size, "File size"),
        (SortKey::Modified, "Date modified"),
    ];
    let mut key = app.sort.key;
    let more = |ui: &mut Ui| clocks::menu(ui, app);
    choice(ui, "sort", 104.0, &mut key, &options, more).on_hover_text("Sort by");
    app.sort.key = key;
}
