//! The filter button, its menu, and what the filter is set to.

use std::collections::{BTreeMap, BTreeSet};

use chrono::DateTime;
use culler_core::{ColorMode, Filter, Options, Section, Value};
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, Label, Painter, Popup, PopupCloseBehavior, Pos2, Rect,
    Response, RichText, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};

use super::marks;
use super::status::count;
use crate::app::{CullerApp, Summary};
use crate::theme;

const MENU_WIDTH: f32 = 270.0;
const HEADER: f32 = 26.0;
const ROW: f32 = 22.0;
const FOOTER: f32 = 26.0;
const SEARCH: f32 = 30.0;
/// With more keywords than this, there is a field to find one.
const MANY: usize = 12;
/// Left of the check boxes, where the headers have their arrow.
const INDENT: f32 = 20.0;
const CHECK_BOX: f32 = 14.0;
const SWATCH: f32 = 11.0;
const GAP: f32 = 7.0;

/// What the menu lists while it is open. A row must not move away from under the
/// pointer, so none is taken out until the menu is shut, and new ones wait while
/// the pointer is on the list. Only a section without any takes them at once.
#[derive(Default)]
pub struct MenuState {
    rows: BTreeMap<Section, Options>,
    /// The sections with rows that wait.
    waiting: BTreeSet<Section>,
    /// Which count all of them are from.
    number: Option<usize>,
    /// Where the list was in the last frame.
    list: Option<Rect>,
    /// Only keywords with this in them are listed.
    search: String,
}

impl MenuState {
    /// `may_add` says whether a section can take in new rows.
    fn follow(&mut self, summary: &Summary, may_add: impl Fn(Section) -> bool) {
        if self.number == Some(summary.number) {
            return;
        }
        self.waiting.clear();
        for (&section, options) in &summary.options {
            let rows = self.rows.entry(section).or_default();
            let may_add = may_add(section) || rows.values.is_empty();
            if !rows.follow(options, may_add) {
                self.waiting.insert(section);
            }
        }
        self.number = self.waiting.is_empty().then_some(summary.number);
    }

    fn is_wanted(&self, value: &Value) -> bool {
        match value {
            Value::Name(name) => name.contains(self.search.trim()),
            _ => self.search.trim().is_empty(),
        }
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
    let mut menu = std::mem::take(&mut app.filter_menu);
    let list = menu.list;
    let is_on_list = list.is_some_and(|list| ui.rect_contains_pointer(list));
    let open = Section::ALL.map(|section| (section, app.is_section_open(section)));
    let may_add = |section| !is_on_list || !open.contains(&(section, true));
    menu.follow(&app.summary, may_add);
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
                show_section(ui, app, &mut menu, section);
            }
        });
    menu.list = Some(list.inner_rect);
    app.filter_menu = menu;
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
    all_keywords(ui, row, &mut app.filter.all_keywords);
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
    ui.add_enabled_ui(app.filter != Filter::default(), |ui| {
        let clear = ui.interact(place(0.0), id.with("clear"), Sense::click());
        let name = "Clear all checks";
        marks::finish_button(ui, clear.rect, &clear, name, false, draw_cross);
        if clear.on_hover_text(name).clicked() {
            app.filter = Filter::default();
        }
    });
}

/// The check box at the left end of the footer.
fn all_keywords(ui: &Ui, row: Rect, is_checked: &mut bool) {
    let name = "All keywords";
    let painter = ui.painter();
    let text = painter.layout_no_wrap(name.to_owned(), theme::body(), theme::TEXT);
    let middle = row.center().y;
    let left = row.left() + INDENT;
    let at = pos2(left + CHECK_BOX + GAP, middle - text.size().y / 2.0);
    let right = at.x + text.size().x + GAP;
    let area = Rect::from_min_max(pos2(left - GAP, row.top()), pos2(right, row.bottom()));
    let id = ui.scope_id().with("all keywords");
    let response = ui.interact(area, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *is_checked, name));
    hover_plate(ui, area, &response);
    let square = Rect::from_center_size(
        pos2(left + CHECK_BOX / 2.0, middle),
        vec2(CHECK_BOX, CHECK_BOX),
    );
    check_box(painter, square, *is_checked);
    painter.galley(at, text, theme::TEXT);
    let tip = "Show only photos that have every checked keyword. If “No keywords” is \
               checked too, photos without keywords are shown as well.";
    if response.on_hover_text(tip).clicked() {
        *is_checked = !*is_checked;
    }
}

fn show_section(ui: &mut Ui, app: &mut CullerApp, menu: &mut MenuState, section: Section) {
    let is_open = app.is_section_open(section);
    let nothing = Options::default();
    let options = menu.rows.get(&section).unwrap_or(&nothing);
    let checked = app.filter.checked(section).len();
    let mut notes = Vec::new();
    if checked > 0 && !is_open {
        notes.push(format!("{} checked", count(checked)));
    }
    // Only one of these, or they would reach the title.
    if menu.waiting.contains(&section) {
        notes.push("more to list".to_owned());
    } else if options.unread > 0 {
        notes.push(format!("{} left to read", count(options.unread)));
    }
    let has_search = section == Section::Keywords && options.values.len() > MANY;
    let mut rows: Vec<_> = match is_open {
        true => options.values.iter().collect(),
        false => Vec::new(),
    };
    if has_search {
        // What is checked can always be unchecked.
        rows.retain(|(value, _)| menu.is_wanted(value) || app.filter.is_checked(section, value));
    }
    let is_in_vain = has_search && is_open && rows.is_empty();
    let search_height = if has_search && is_open { SEARCH } else { 0.0 };
    let below = match is_open {
        true => {
            let lines = rows.len() + usize::from(is_in_vain);
            lines as f32 * ROW + search_height + 3.0
        }
        false => 0.0,
    };

    // The header and the search field stay in view as long as any row does.
    let size = vec2(ui.available_width(), HEADER);
    let (place, _) = ui.allocate_exact_size(size, Sense::hover());
    let clip = ui.clip_rect();
    let shift = (clip.top() - place.top()).clamp(0.0, below - search_height);
    let rect = place.translate(vec2(0.0, shift));
    let header = header(ui, rect, section, &notes, is_open);
    if header.gained_focus() || (header.clicked() && shift > 0.0) {
        ui.scroll_to_rect(place, header.clicked().then_some(Align::TOP));
    }
    if header.clicked() {
        app.toggle_section(section);
    }
    if !is_open {
        return;
    }
    let mut toggled = None;
    let search = has_search.then(|| {
        let (place, _) = ui.allocate_exact_size(vec2(size.x, SEARCH), Sense::hover());
        let place = place.translate(vec2(0.0, shift));
        search_field(ui, place, menu.search.clone())
    });
    ui.scope(|ui| {
        let top = rect.bottom() + search_height;
        ui.set_clip_rect(clip.with_min_y(clip.top().max(top)));
        for (value, count) in rows {
            let is_checked = app.filter.is_checked(section, value);
            if row(ui, section, value, *count, is_checked).clicked() {
                toggled = Some(value.clone());
            }
        }
        if is_in_vain {
            let (line, _) = ui.allocate_exact_size(vec2(size.x, ROW), Sense::hover());
            let at = pos2(line.left() + INDENT, line.center().y);
            let text = "No keyword contains this text";
            let align = Align2::LEFT_CENTER;
            ui.painter()
                .text(at, align, text, theme::body(), theme::WEAK_TEXT);
        }
    });
    if let Some(value) = toggled {
        app.filter.toggle(section, value);
    }
    if let Some(search) = search {
        if search != menu.search {
            // What is found is listed from here.
            ui.scroll_to_rect(place, Some(Align::TOP));
        }
        menu.search = search;
    }
    ui.add_space(3.0);
}

/// Returns what is in the field now.
fn search_field(ui: &mut Ui, row: Rect, mut text: String) -> String {
    let left = pos2(row.left() + INDENT, row.top() + 2.0);
    let place = Rect::from_min_max(left, row.right_bottom() - vec2(6.0, 5.0));
    let field = TextEdit::singleline(&mut text)
        .hint_text("Find a keyword")
        .align(Align2::LEFT_CENTER);
    // Not `put`, which would also move what comes next.
    let mut child = ui.new_child(UiBuilder::new().max_rect(place));
    child.add_sized(place.size(), field);
    text
}

/// A click opens or shuts the section.
fn header(ui: &Ui, rect: Rect, section: Section, notes: &[String], is_open: bool) -> Response {
    let title = section.title();
    let response = ui.interact(rect, ui.scope_id().with(section), Sense::click());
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
    let size = vec2(ui.available_width(), ROW);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.gained_focus() {
        // Not below the header and the search field.
        let above = vec2(0.0, HEADER + SEARCH);
        ui.scroll_to_rect(rect.union(rect.translate(-above)), None);
    }
    let photos = format!("({})", count(photos));
    response.widget_info(|| {
        let text = format!("{} {photos}", name(section, value));
        WidgetInfo::selected(Role::CheckBox, true, is_checked, text)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let name = name(section, value);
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
    let shown = match section {
        // The name of the photographer comes first, and often a long text after.
        Section::Copyright => start_of(ui, &name, room),
        _ => marks::shorten(ui, &name, &theme::body(), room),
    };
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

/// As much of `text` as fits, with a sign that there is more.
fn start_of(ui: &Ui, text: &str, room: f32) -> String {
    let font = theme::body();
    let mut width = |letter| ui.fonts_mut(|fonts| fonts.glyph_width(&font, letter));
    if text.chars().map(&mut width).sum::<f32>() <= room {
        return text.to_owned();
    }
    let mut left = room - width('…');
    let fitting = text.chars().take_while(|letter| {
        left -= width(*letter);
        left >= 0.0
    });
    let start: String = fitting.collect();
    format!("{}…", start.trim_end())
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
        Value::Color(mode) => match mode {
            ColorMode::Rgb => "RGB",
            ColorMode::Grayscale => "Grayscale",
            ColorMode::Cmyk => "CMYK",
            ColorMode::Lab => "Lab",
            ColorMode::Indexed => "Indexed",
            ColorMode::Other => "Other",
        },
        // A copyright notice can have several lines.
        Value::Name(name) => return name.text().split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Iso(iso) => return iso.to_string(),
        Value::Unknown => "Unknown",
        Value::Missing => match section {
            Section::Labels => "No label",
            Section::Ratings => "No rating",
            Section::Keywords => "No keywords",
            Section::Copyright => "No copyright",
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
        let others = [&Value::OtherRatio, &Value::Color(ColorMode::Other)];
        let has_other = others.iter().any(|other| checked.contains(other));
        let is_unclear = match section {
            // "No keywords" by itself is clear.
            Section::Keywords | Section::Copyright => !(has_missing && checked.len() == 1),
            Section::Iso | Section::DateCreated | Section::DateModified => true,
            Section::Labels | Section::Ratings => false,
            _ => has_missing || has_other,
        };
        let title = match section == Section::Keywords && filter.all_keywords && checked.len() > 1 {
            true => "All keywords",
            false => section.title(),
        };
        Some(match is_unclear {
            true => format!("{title}: {names}"),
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
            (Section::Camera, Value::Name(Name::new("Canon EOS R5"))),
            (Section::Lens, Value::Missing),
            (Section::DateModified, Value::Day(20_454)),
        ] {
            filter.toggle(section, value);
        }
        let expected = "No label  ·  5 stars, 1 star  ·  Date modified: 2026-01-01  ·  \
                        Canon EOS R5  ·  Lens: Unknown  ·  ISO: 400, 1600";
        assert_eq!(summary(&filter), expected);
        assert_eq!(summary(&Filter::default()), "");

        let mut filter = Filter::default();
        filter.all_keywords = true;
        let keyword = |text: &str| Value::Name(Name::new(text));
        filter.toggle(Section::Keywords, keyword("cake"));
        filter.toggle(Section::Copyright, Value::Missing);
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Rgb));
        assert_eq!(summary(&filter), "RGB  ·  Keywords: cake  ·  No copyright");
        filter.toggle(Section::Keywords, keyword("Dance"));
        filter.toggle(Section::Copyright, keyword("(c) 2026\nSomeone"));
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Other));
        let expected = "Color mode: RGB, Other  ·  All keywords: cake, Dance  ·  \
                        Copyright: (c) 2026 Someone, No copyright";
        assert_eq!(summary(&filter), expected);
    }
}
