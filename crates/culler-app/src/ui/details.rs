//! The right panel: everything about the focused photo.

use culler_core::{FileKind, PhotoId};
use culler_develop::{Badge, badge};
use culler_image::Metadata;
use eframe::egui::{
    Align, CollapsingHeader, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense, Ui, vec2,
};

use super::facts::{self, Row};
use super::{display, grid, inspect, loupe_bar, marks, part, rating, status};
use crate::app::{CullerApp, Mode};
use crate::library::{Look, Origin, Size};
use crate::theme;

const NAMES: f32 = 92.0;
/// Below this width of a value, it goes under its name.
const LEAST_VALUE: f32 = 110.0;
/// Height of the preview, compared to its width.
const PREVIEW: f32 = 0.75;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    // As if the scroll bar was always there, so that nothing changes its size
    // when it appears.
    let width = ui.available_width() - ui.spacing().scroll.allocated_width();
    let margin = Margin::symmetric(12, 10);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.set_width(width - margin.sum().x);
            let selected = match app.mode {
                Mode::Grid => app.selection.ids(),
                Mode::Loupe | Mode::Compare => Vec::new(),
            };
            match app.selection.focused() {
                Some(id) if app.photo(id).is_some() => contents(ui, app, id, &selected),
                _ => {
                    ui.label(RichText::new("No photo selected").color(theme::WEAK_TEXT));
                }
            }
        });
    });
}

fn contents(ui: &mut Ui, app: &mut CullerApp, id: PhotoId, selected: &[PhotoId]) {
    preview(ui, app, id);
    if selected.len() > 1 {
        let sizes = selected.iter().filter_map(|&id| app.photo(id));
        let total = sizes.map(|photo| photo.size + photo.paired_size).sum();
        ui.label(RichText::new(status::plural(selected.len(), "photo") + " selected").strong());
        rows(ui, &[("Total size", facts::bytes(total))]);
        rating::show(ui, app, id, &app.targets());
        ui.separator();
        heading(ui, "Focused photo");
    }
    if let Some(photo) = app.photo(id) {
        let name = crate::tree::name(&photo.primary);
        ui.add(
            Label::new(RichText::new(name).strong())
                .wrap()
                .selectable(true),
        );
        for problem in photo.problem.iter().chain(&photo.sidecar_problem) {
            warning(ui, problem);
        }
    }
    if selected.len() <= 1 {
        rating::show(ui, app, id, &app.targets());
    }

    let framing = app.library.framing(id);
    let metadata = app.library.metadata(id);
    let is_read = app.library.has_metadata_answer(id);
    let unknown = Metadata::default();
    let shown = metadata.as_deref().or(is_read.then_some(&unknown));
    ui.add_space(4.0);
    display::show(ui, shown, selected.len() > 1);
    ui.add_space(2.0);
    inspect::histogram(ui, app, id);
    let Some(photo) = app.photo(id) else {
        return;
    };
    section(ui, "File", &facts::about_file(photo, framing.as_ref()));
    match &metadata {
        Some(metadata) => {
            let reading = app.library.reading(id);
            let correction = reading.map(|reading| reading.correction);
            let rows = facts::about_photo(metadata, correction.unwrap_or_default());
            section(ui, "Photo", &rows);
        }
        None if !is_read => {
            ui.label(RichText::new("Reading the photo…").color(theme::WEAK_TEXT));
        }
        None => {}
    }
    if let Some(develop) = &photo.xmp.develop {
        let is_edited_raw = photo.kind == FileKind::Raw && app.library.is_edited(id, app.look);
        let origin = inspect::origin(app, id).filter(|_| is_edited_raw);
        let (shown, hidden) = facts::edits(develop, origin == Some(Origin::Developed));
        section(ui, "Edits", &shown);
        if shown.is_empty() && (is_edited_raw || !hidden.is_empty()) {
            heading(ui, "Edits");
        }
        if !hidden.is_empty() {
            let text = format!("Not shown in the picture: {}", hidden.join(", "));
            let text = RichText::new(text).color(theme::WEAK_TEXT);
            ui.add(Label::new(text).wrap().selectable(true));
        }
        if is_edited_raw {
            // There is a line also as long as it is not known.
            let text = match origin {
                Some(Origin::Developed) => "Developed from RAW",
                Some(_) => "Quick preview",
                None => " ",
            };
            ui.label(RichText::new(text).color(theme::WEAK_TEXT));
        }
    }
    if let Some(metadata) = &metadata {
        let tags = facts::other_tags(metadata);
        if !tags.is_empty() {
            ui.add_space(6.0);
            CollapsingHeader::new(format!("All other EXIF tags ({})", tags.len()))
                .id_salt("exif")
                .show_unindented(ui, |ui| {
                    for (name, value) in tags {
                        row(ui, name, value);
                    }
                });
        }
    }
}

fn preview(ui: &mut Ui, app: &mut CullerApp, id: PhotoId) {
    let width = ui.available_width();
    let size = vec2(width, (width * PREVIEW).round());
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let pixels = width * ui.pixels_per_point();
    let grid = Size::Grid.max_edge().unwrap_or(0) as f32;
    let look = app.look;
    let mut get = |size| app.textures.get(ui.ctx(), &mut app.library, id, size, look);
    let large = if pixels > grid {
        get(Size::Large)
    } else {
        None
    };
    let texture = large.or_else(|| get(Size::Grid));
    let Some(texture) = texture else {
        let shape = grid::fit(vec2(3.0, 2.0), area);
        ui.painter().rect_filled(shape, 0.0, theme::PLACEHOLDER);
        return;
    };
    // A small photo is not enlarged.
    let size = texture.resolution_vec2();
    let is_small = size.max_elem() < grid && size.max_elem() < pixels;
    let place = match is_small {
        true => {
            let size = size / ui.pixels_per_point();
            eframe::egui::Rect::from_center_size(area.center(), size)
        }
        false => grid::fit(size, area),
    };
    grid::paint_image(ui.painter(), &texture, place, eframe::egui::Color32::WHITE);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(area));
    inspect::warnings(ui, app, &painter, id, &[Size::Grid], place);
    part::show(ui, app, &painter, id, place);
    // Last, as the rectangle may be hardly larger and would cover it.
    inspect::focus(app, &painter, id, &[Size::Grid], place);
    let develop = app.photo(id).and_then(|photo| photo.xmp.develop.as_ref());
    let badge = badge(develop);
    if badge != Badge::None && look == Look::Edited {
        let text = RichText::new(loupe_bar::badge_text(badge)).small();
        ui.label(text.color(theme::WEAK_TEXT));
    }
}

fn warning(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
        marks::warning(ui.painter(), rect.center(), 6.0, theme::TEXT);
        ui.add(Label::new(text).wrap().selectable(true));
    });
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).small().color(theme::WEAK_TEXT));
}

fn section(ui: &mut Ui, name: &str, all: &[Row]) {
    if !all.is_empty() {
        heading(ui, name);
        rows(ui, all);
    }
}

fn rows(ui: &mut Ui, all: &[Row]) {
    for (name, value) in all {
        row(ui, name, value);
    }
}

fn row(ui: &mut Ui, name: &str, value: &str) {
    ui.spacing_mut().item_spacing.y = 3.0;
    let name = Label::new(RichText::new(name).color(theme::WEAK_TEXT));
    let value = Label::new(value).wrap().selectable(true);
    if ui.available_width() - NAMES < LEAST_VALUE {
        ui.add(name.wrap());
        ui.add(value);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(NAMES, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(NAMES);
            ui.add(name.wrap());
        });
        ui.vertical(|ui| ui.add(value));
    });
}
