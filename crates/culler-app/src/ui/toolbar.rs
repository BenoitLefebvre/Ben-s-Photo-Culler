//! The bar at the top: filter, order, and the buttons that hide the panels.

use culler_core::{FileKind, Filter, RatingFilter, RejectFilter, SortKey};
use culler_xmp::Label;
use eframe::egui::{
    Align, ComboBox, CornerRadius, Layout, PopupCloseBehavior, Rect, Role, Sense, Stroke,
    StrokeKind, Ui, WidgetInfo, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::theme;

const LABELS: [(Label, &str); 5] = [
    (Label::Red, "6"),
    (Label::Yellow, "7"),
    (Label::Green, "8"),
    (Label::Blue, "9"),
    (Label::Purple, ""),
];

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let (filter, sort) = (app.filter.clone(), app.sort);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        panel_button(ui, "folders", true, &mut app.settings.shows_folders);
        gap(ui);
        rating(ui, app);
        gap(ui);
        labels(ui, app);
        gap(ui);
        rejects(ui, &mut app.filter);
        kinds(ui, app);
        edits(ui, &mut app.filter);
        if app.filter != Filter::default()
            && ui
                .button("Clear")
                .on_hover_text("Show all photos again")
                .clicked()
        {
            app.filter = Filter::default();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            panel_button(ui, "details", false, &mut app.settings.shows_details);
            gap(ui);
            order(ui, app);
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

fn rating(ui: &mut Ui, app: &mut CullerApp) {
    let of = |is_exact: bool, stars| match is_exact {
        true => RatingFilter::Exactly(stars),
        false => RatingFilter::AtLeast(stars),
    };
    let stars = match app.filter.rating {
        RatingFilter::AtLeast(stars) | RatingFilter::Exactly(stars) => stars,
        RatingFilter::Any | RatingFilter::Unrated => 0,
    };
    let (sign, meaning) = match app.is_exact {
        true => ("=", "Shows exactly this many stars. Click for at least."),
        false => ("≥", "Shows at least this many stars. Click for exactly."),
    };
    if ui.button(sign).on_hover_text(meaning).clicked() {
        app.is_exact = !app.is_exact;
        if stars > 0 {
            app.filter.rating = of(app.is_exact, stars);
        }
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for star in 1..=5 {
            let amount = match (app.is_exact, star) {
                (true, 1) => "exactly 1 star".to_owned(),
                (true, _) => format!("exactly {star} stars"),
                (false, 1) => "1 star or more".to_owned(),
                (false, 5) => "5 stars".to_owned(),
                (false, _) => format!("{star} stars or more"),
            };
            let name = format!("Show {amount}");
            let size = vec2(19.0, 22.0);
            let button = marks::button(ui, size, &name, false, |painter, center, color| {
                if star <= stars {
                    marks::star(painter, center, 7.0, theme::TEXT);
                } else {
                    marks::empty_star(painter, center, 7.0, color);
                }
            });
            if button.clicked() {
                app.filter.rating = if star == stars {
                    RatingFilter::Any
                } else {
                    of(app.is_exact, star)
                };
            }
        }
    });
    let is_unrated = app.filter.rating == RatingFilter::Unrated;
    if ui
        .selectable_label(is_unrated, "Unrated")
        .on_hover_text("Show photos without a rating. Rejected ones have one.")
        .clicked()
    {
        app.filter.rating = match is_unrated {
            true => RatingFilter::Any,
            false => RatingFilter::Unrated,
        };
    }
}

fn labels(ui: &mut Ui, app: &mut CullerApp) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 1.0;
        let chosen = &mut app.filter.labels;
        for (label, key) in LABELS {
            let name = theme::label_name(&label);
            let key = match key {
                "" => String::new(),
                key => format!(". The key {key} sets it."),
            };
            let text = format!("Show {}{key}", name.to_lowercase());
            if swatch(ui, &label, &text, chosen.contains(name)) && !chosen.remove(name) {
                chosen.insert(name.to_owned());
            }
        }
        // One for all that have no color here.
        let others = &app.summary.other_labels;
        if !others.is_empty() {
            let names = others.iter().map(String::as_str).collect::<Vec<_>>();
            let text = format!("Show other labels: {}", names.join(", "));
            let is_chosen = others.is_subset(chosen);
            let label = Label::Other(String::new());
            if swatch(ui, &label, &text, is_chosen) {
                if is_chosen {
                    chosen.retain(|name| !others.contains(name));
                } else {
                    chosen.extend(others.iter().cloned());
                }
            }
        }
    });
}

/// A label to filter by. True if clicked.
fn swatch(ui: &mut Ui, label: &Label, name: &str, is_chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 22.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_chosen, name));
    let radius = if response.hovered() { 7.0 } else { 6.0 };
    let square = Rect::from_center_size(rect.center(), vec2(2.0 * radius, 2.0 * radius));
    marks::label(ui.painter(), square, label);
    if is_chosen {
        let stroke = Stroke::new(1.5, theme::TEXT);
        let ring = square.expand(2.5);
        ui.painter()
            .rect_stroke(ring, CornerRadius::same(3), stroke, StrokeKind::Middle);
    }
    marks::focus_ring(ui, rect, &response);
    response.on_hover_text(name).clicked()
}

fn rejects(ui: &mut Ui, filter: &mut Filter) {
    let options = [
        (RejectFilter::Any, "Rejects"),
        (RejectFilter::Hide, "No rejects"),
        (RejectFilter::Only, "Only rejects"),
    ];
    choice(
        ui,
        "rejects",
        60.0,
        &mut filter.reject,
        &options,
        "All photos",
    )
    .on_hover_text("Rejected photos. The key X rejects a photo.");
}

fn edits(ui: &mut Ui, filter: &mut Filter) {
    let options = [
        (None, "Edits"),
        (Some(true), "Edited"),
        (Some(false), "Not edited"),
    ];
    choice(
        ui,
        "edits",
        52.0,
        &mut filter.edited,
        &options,
        "All photos",
    )
    .on_hover_text("Photos with edits from Camera Raw or Lightroom");
}

fn choice<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: &str,
    width: f32,
    value: &mut T,
    options: &[(T, &str)],
    first: &str,
) -> eframe::egui::Response {
    let current = options.iter().find(|(option, _)| option == value);
    ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(current.map_or("", |(_, text)| text))
        .show_ui(ui, |ui| {
            for (option, text) in options {
                // The first option filters nothing out. The button only names
                // what it is about then.
                let text = if *option == options[0].0 { first } else { text };
                ui.selectable_value(value, *option, text);
            }
        })
        .response
}

fn kinds(ui: &mut Ui, app: &mut CullerApp) {
    let chosen = &mut app.filter.kinds;
    let text = match chosen.len() {
        0 => "Types".to_owned(),
        1 => kind_name(*chosen.first().expect("there is one")).to_owned(),
        count => format!("{count} types"),
    };
    // One that is chosen can be taken back, also where there are none.
    let present: Vec<_> = app.summary.kinds.union(chosen).copied().collect();
    ComboBox::from_id_salt("kinds")
        .width(54.0)
        .selected_text(text)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            if ui.selectable_label(chosen.is_empty(), "All").clicked() {
                chosen.clear();
            }
            for kind in present {
                let mut is_chosen = chosen.contains(&kind);
                if ui.checkbox(&mut is_chosen, kind_name(kind)).changed() && !chosen.remove(&kind) {
                    chosen.insert(kind);
                }
            }
        })
        .response
        .on_hover_text("File types");
}

fn kind_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Raw => "RAW",
        FileKind::Jpeg => "JPEG",
        FileKind::Heif => "HEIC",
        FileKind::Png => "PNG",
        FileKind::Tiff => "TIFF",
        FileKind::WebP => "WebP",
        FileKind::Gif => "GIF",
        FileKind::Bmp => "BMP",
        FileKind::Avif => "AVIF",
        FileKind::Psd => "PSD",
    }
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
    choice(
        ui,
        "sort",
        104.0,
        &mut app.sort.key,
        &options,
        "Capture time",
    )
    .on_hover_text("Sort by");
}
