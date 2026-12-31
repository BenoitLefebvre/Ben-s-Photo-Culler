//! The filter button, its menu, and what the filter is set to.

use std::collections::BTreeMap;

use chrono::DateTime;
use culler_core::{Filter, Options, Section, Value};
use eframe::egui::{
    Align2, Color32, CornerRadius, Label, Painter, Popup, PopupCloseBehavior, Pos2, Rect, Response,
    RichText, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

use super::marks;
use super::status::count;
use crate::app::{CullerApp, Summary};
use crate::theme;

const MENU_WIDTH: f32 = 270.0;
const HEADER: f32 = 26.0;
const ROW: f32 = 22.0;
const FOOTER: f32 = 26.0;
/// Left of the check boxes, where the headers have their arrow.
const INDENT: f32 = 20.0;
const CHECK_BOX: f32 = 14.0;
const SWATCH: f32 = 11.0;
const GAP: f32 = 7.0;

/// What the menu lists while it is open. A row must not move away from under the
/// pointer, so none is taken out until the menu is shut, and new ones wait while
/// the pointer is on the list.
#[derive(Default)]
pub struct MenuState {
    rows: BTreeMap<Section, Options>,
    /// Which count all of them are from.
    number: Option<usize>,
    /// Where the list was in the last frame.
    list: Option<Rect>,
}

impl MenuState {
    /// `may_add` says whether a section can take in new rows.
    fn follow(&mut self, summary: &Summary, may_add: impl Fn(Section) -> bool) {
        if self.number == Some(summary.number) {
            return;
        }
        let mut is_complete = true;
        for (&section, options) in &summary.options {
            let rows = self.rows.entry(section).or_default();
            is_complete &= rows.follow(options, may_add(section));
        }
        self.number = is_complete.then_some(summary.number);
    }
}

/// The button that opens the menu, and while a filter is on, the one that
/// clears it.
pub fn button(ui: &mut Ui, app: &mut CullerApp) {
    let is_on = app.filter.is_on();
    let button = menu_button(ui, is_on);
    let menu = Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let top = button.rect.bottom();
    if menu.show(|ui| show_menu(ui, app, top)).is_none() {
        app.filter_menu = MenuState::default();
    }
    if is_on {
        let clear = marks::button(ui, vec2(22.0, 22.0), "Clear the filter", false, draw_cross);
        if clear.clicked() {
            app.filter = Filter::default();
        }
    }
}

/// Names what is checked, as far as there is room.
pub fn active(ui: &mut Ui, app: &CullerApp) {
    if app.filter.is_on() {
        let text = RichText::new(summary(&app.filter)).color(theme::TEXT);
        // It shows all of the text under the pointer if that was cut off.
        ui.add(Label::new(text).truncate());
    }
}

fn menu_button(ui: &mut Ui, is_on: bool) -> Response {
    let font = theme::body();
    let color = if is_on { theme::ACCENT } else { theme::TEXT };
    let text = ui
        .painter()
        .layout_no_wrap("Filter".to_owned(), font, color);
    let size = vec2(text.size().x + 46.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_on, "Filter"));
    let visuals = ui.style().interact(&response);
    let painter = ui.painter();
    painter.rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    let middle = rect.center().y;
    funnel(painter, pos2(rect.left() + 15.0, middle), is_on, color);
    let at = pos2(rect.left() + 26.0, middle - text.size().y / 2.0);
    painter.galley(at, text, color);
    marks::chevron(painter, pos2(rect.right() - 11.0, middle), true, color);
    marks::focus_ring(ui, rect, &response);
    let tip = match is_on {
        true => "Some photos may be hidden. Click to change which are shown.",
        false => "Choose which photos to show",
    };
    response.on_hover_text(tip)
}

/// `top` is where the menu begins.
fn show_menu(ui: &mut Ui, app: &mut CullerApp, top: f32) {
    ui.set_width(MENU_WIDTH);
    ui.spacing_mut().item_spacing.y = 0.0;
    // Below the sections: a line, the footer, and the edge of the menu.
    let room = ui.ctx().content_rect().bottom() - top - FOOTER - 36.0;
    let room = room.max(100.0);
    let list = app.filter_menu.list;
    let is_on_list = list.is_some_and(|list| ui.rect_contains_pointer(list));
    let open = Section::ALL.map(|section| (section, app.is_section_open(section)));
    let may_add = |section| !is_on_list || !open.contains(&(section, true));
    app.filter_menu.follow(&app.summary, may_add);
    let list = ScrollArea::vertical()
        .auto_shrink([false, true])
        .max_height(room)
        // Else it stays as high as the menu was in the last frame.
        .min_scrolled_height(room)
        .show(ui, |ui| {
            for (index, section) in Section::ALL.into_iter().enumerate() {
                if index > 0 {
                    line(ui);
                }
                show_section(ui, app, section);
            }
        });
    app.filter_menu.list = Some(list.inner_rect);
    line(ui);
    footer(ui, app);
}

fn line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    let stroke = Stroke::new(1.0, theme::SELECTED);
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
}

fn footer(ui: &mut Ui, app: &mut CullerApp) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), FOOTER), Sense::hover());
    let size = vec2(26.0, 22.0);
    let place = |from_right: f32| {
        let center = pos2(row.right() - from_right - size.x / 2.0, row.center().y);
        Rect::from_center_size(center, size)
    };
    let pins = &mut app.settings.pins_filter;
    let is_pinned = *pins;
    let name = match is_pinned {
        true => "Clear the filter when another folder is opened",
        false => "Keep the filter when another folder is opened",
    };
    let id = ui.scope_id();
    let pin = ui.interact(place(size.x + 4.0), id.with("pin"), Sense::click());
    marks::finish_button(ui, pin.rect, &pin, name, is_pinned, |painter, at, color| {
        push_pin(painter, at, is_pinned, color);
    });
    if pin.on_hover_text(name).clicked() {
        *pins = !is_pinned;
    }
    ui.add_enabled_ui(app.filter.is_on(), |ui| {
        let clear = ui.interact(place(0.0), id.with("clear"), Sense::click());
        let name = "Clear all checks";
        marks::finish_button(ui, clear.rect, &clear, name, false, draw_cross);
        if clear.on_hover_text(name).clicked() {
            app.filter = Filter::default();
        }
    });
}

fn show_section(ui: &mut Ui, app: &mut CullerApp, section: Section) {
    let is_open = app.is_section_open(section);
    let (checked, unread) = {
        let options = app.filter_menu.rows.get(&section);
        let unread = options.map_or(0, |options| options.unread);
        (app.filter.checked(section).len(), unread)
    };
    let mut notes = Vec::new();
    if checked > 0 && !is_open {
        notes.push(format!("{} checked", count(checked)));
    }
    if unread > 0 {
        notes.push(format!("{} left to read", count(unread)));
    }
    if header(ui, section.title(), &notes, is_open).clicked() {
        app.toggle_section(section);
    }
    if !is_open {
        return;
    }
    let mut toggled = None;
    let options = app.filter_menu.rows.get(&section);
    for (value, count) in options.iter().flat_map(|options| &options.values) {
        let is_checked = app.filter.is_checked(section, value);
        if row(ui, section, value, *count, is_checked).clicked() {
            toggled = Some(value.clone());
        }
    }
    if let Some(value) = toggled {
        app.filter.toggle(section, value);
    }
    ui.add_space(3.0);
}

/// A click opens or shuts the section.
fn header(ui: &mut Ui, title: &str, notes: &[String], is_open: bool) -> Response {
    let (rect, response) = full_width(ui, HEADER);
    response.widget_info(|| {
        let text = [&[title.to_owned()], notes].concat().join(", ");
        WidgetInfo::selected(Role::Button, true, is_open, text)
    });
    if ui.is_rect_visible(rect) {
        hover_plate(ui, rect, &response);
        let painter = ui.painter();
        let middle = rect.center().y;
        let arrow = pos2(rect.left() + 9.0, middle);
        marks::chevron(painter, arrow, is_open, theme::WEAK_TEXT);
        let at = pos2(rect.left() + INDENT, middle);
        painter.text(at, Align2::LEFT_CENTER, title, theme::body(), theme::TEXT);
        let notes = notes.join("  ·  ");
        let at = pos2(rect.right() - 6.0, middle);
        let align = Align2::RIGHT_CENTER;
        painter.text(at, align, notes, theme::small(), theme::WEAK_TEXT);
    }
    response
}

/// An option with its number of photos. A click checks it.
fn row(ui: &mut Ui, section: Section, value: &Value, photos: usize, is_checked: bool) -> Response {
    let (rect, response) = full_width(ui, ROW);
    let name = name(section, value);
    let photos = format!("({})", count(photos));
    response.widget_info(|| {
        let text = format!("{name} {photos}");
        WidgetInfo::selected(Role::CheckBox, true, is_checked, text)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    hover_plate(ui, rect, &response);
    let middle = rect.center().y;
    let mut left = rect.left() + INDENT;
    let square = |left: f32, size: f32| {
        let center = pos2(left + size / 2.0, middle);
        Rect::from_center_size(center, vec2(size, size))
    };
    check_box(ui.painter(), square(left, CHECK_BOX), is_checked);
    left += CHECK_BOX + GAP;
    if let Value::Label(label) = value {
        marks::label(ui.painter(), square(left, SWATCH), label);
        left += SWATCH + GAP;
    }

    let painter = ui.painter();
    let photos = painter.layout_no_wrap(photos, theme::body(), theme::WEAK_TEXT);
    let room = rect.right() - 6.0 - left - photos.size().x - GAP;
    let shown = marks::shorten(ui, &name, &theme::body(), room);
    let is_short = shown != name;
    let text = painter.layout_no_wrap(shown, theme::body(), theme::TEXT);
    let top = middle - text.size().y / 2.0;
    let after = left + text.size().x + GAP;
    painter.galley(pos2(left, top), text, theme::TEXT);
    painter.galley(pos2(after, top), photos, theme::WEAK_TEXT);
    match is_short {
        true => response.on_hover_text(name),
        false => response,
    }
}

fn full_width(ui: &mut Ui, height: f32) -> (Rect, Response) {
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    (rect, response)
}

fn hover_plate(ui: &Ui, rect: Rect, response: &Response) {
    if response.hovered() {
        let radius = CornerRadius::same(3);
        ui.painter().rect_filled(rect, radius, theme::SELECTED);
    }
    marks::focus_ring(ui, rect, response);
}

fn check_box(painter: &Painter, rect: Rect, is_checked: bool) {
    let radius = CornerRadius::same(3);
    if !is_checked {
        let stroke = Stroke::new(1.0, theme::FAINT);
        painter.rect(rect, radius, theme::GRID, stroke, StrokeKind::Inside);
        return;
    }
    painter.rect_filled(rect, radius, theme::ACCENT);
    let points = [vec2(-3.6, 0.2), vec2(-1.1, 2.9), vec2(3.7, -2.8)];
    let points = points.map(|offset| rect.center() + offset);
    painter.add(Shape::line(points.into(), Stroke::new(1.8, theme::LINE)));
}

fn draw_cross(painter: &Painter, center: Pos2, color: Color32) {
    marks::cross(painter, center, 6.0, Stroke::new(1.4, color));
}

fn funnel(painter: &Painter, center: Pos2, is_full: bool, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.2, color);
    let cone = vec![at(-5.5, -4.5), at(5.5, -4.5), at(1.2, 0.8), at(-1.2, 0.8)];
    let spout = vec![at(-1.2, 0.8), at(1.2, 0.8), at(1.2, 3.6), at(-1.2, 5.0)];
    if is_full {
        painter.add(Shape::convex_polygon(cone, color, stroke));
        painter.add(Shape::convex_polygon(spout, color, stroke));
    } else {
        let outline = [&cone[..3], &[spout[2], spout[3], cone[3]]].concat();
        painter.add(Shape::closed_line(outline, stroke));
    }
}

fn push_pin(painter: &Painter, center: Pos2, is_set: bool, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.3, color);
    let head = Rect::from_min_max(at(-2.4, -5.5), at(2.4, 0.5));
    if is_set {
        painter.rect_filled(head, CornerRadius::ZERO, color);
    }
    painter.rect_stroke(head, CornerRadius::ZERO, stroke, StrokeKind::Middle);
    painter.line_segment([at(-4.0, -5.5), at(4.0, -5.5)], stroke);
    painter.line_segment([at(-4.8, 0.8), at(4.8, 0.8)], stroke);
    painter.line_segment([at(0.0, 0.8), at(0.0, 6.0)], stroke);
}

/// What `value` is called in the menu.
fn name(section: Section, value: &Value) -> String {
    let text = match value {
        Value::Label(label) => theme::label_name(label),
        Value::Stars(1) => "1 star",
        Value::Stars(stars) => return format!("{stars} stars"),
        Value::Rejected => "Rejected",
        Value::AllRaw => "All RAW photos",
        Value::Type(kind) => kind,
        Value::Edited => "Edited",
        Value::NotEdited => "Not edited",
        Value::Day(day) => return date(*day),
        Value::Landscape => "Landscape",
        Value::Portrait => "Portrait",
        Value::Square => "Square",
        Value::Ratio(long, short) => return format!("{long}:{short}"),
        Value::OtherRatio => "Other",
        Value::Name(name) => &name.0,
        Value::Iso(iso) => return iso.to_string(),
        Value::Missing => match section {
            Section::Labels => "No label",
            Section::Ratings => "No rating",
            Section::DateCreated | Section::DateModified => "No date",
            _ => "Unknown",
        },
    };
    text.to_owned()
}

fn date(day: i64) -> String {
    let start = day.checked_mul(24 * 60 * 60);
    let start = start.and_then(|seconds| DateTime::from_timestamp(seconds, 0));
    start.map_or_else(
        || "Unknown".into(),
        |day| day.format("%Y-%m-%d").to_string(),
    )
}

/// Everything that is checked, such as `5 stars, 3 stars  ·  Red`.
fn summary(filter: &Filter) -> String {
    let parts = Section::ALL.into_iter().filter_map(|section| {
        let checked = filter.checked(section);
        let names: Vec<_> = checked.iter().map(|value| name(section, value)).collect();
        let names = (!names.is_empty()).then(|| names.join(", "))?;
        // Where the values do not say what they are about.
        let has_missing = checked.contains(&&Value::Missing);
        let has_other = checked.contains(&&Value::OtherRatio);
        let is_unclear = match section {
            Section::Iso | Section::DateCreated | Section::DateModified => true,
            Section::Labels | Section::Ratings => false,
            _ => has_missing || has_other,
        };
        Some(match is_unclear {
            true => format!("{}: {names}", section.title()),
            false => names,
        })
    });
    parts.collect::<Vec<_>>().join("  ·  ")
}

#[cfg(test)]
mod tests {
    use culler_core::Name;

    use super::*;

    #[test]
    fn the_summary_says_what_every_value_is_about() {
        let mut filter = Filter::default();
        for (section, value) in [
            (Section::Iso, Value::Iso(1600)),
            (Section::Iso, Value::Iso(400)),
            (Section::Ratings, Value::Stars(1)),
            (Section::Ratings, Value::Stars(5)),
            (Section::Labels, Value::Missing),
            (Section::Camera, Value::Name(Name("Canon EOS R5".into()))),
            (Section::Lens, Value::Missing),
            (Section::DateModified, Value::Day(20_454)),
        ] {
            filter.toggle(section, value);
        }
        let expected = "No label  ·  5 stars, 1 star  ·  Date modified: 2026-01-01  ·  \
                        Canon EOS R5  ·  Lens: Unknown  ·  ISO: 400, 1600";
        assert_eq!(summary(&filter), expected);
        assert_eq!(summary(&Filter::default()), "");
    }
}
