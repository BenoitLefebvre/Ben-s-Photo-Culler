//! The columns of the filter bar, one for each section that the user has chosen.

use culler_core::{Section, Value};
use eframe::egui::{
    Align2, Button, Label, PointerButton, Popup, Rect, Response, RichText, Role, ScrollArea, Sense,
    Stroke, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use super::super::{marks, status::count, status::plural};
use super::{BarState, COLUMNS, List, check_box, hover_plate, is_clicked, names::name, push_pin};
use crate::app::CullerApp;
use crate::theme;

/// Five fit into the smallest window. More scroll there.
const NARROWEST: f32 = 170.0;
const WIDEST: f32 = 260.0;
/// For the buttons at the right end.
const END: f32 = 30.0;
const HEADER: f32 = 25.0;
const ROW: f32 = 22.0;
const SEARCH: f32 = 28.0;
/// With more options than this, there is a field to find one.
const MANY: usize = 12;
/// How many options are in view, unless the user makes the bar taller.
const IN_VIEW: usize = 10;
const PADDING: f32 = 7.0;
const CHECK_BOX: f32 = 14.0;
const GAP: f32 = 7.0;

/// What the user wants to do with the columns.
pub enum Change {
    /// To another section, or away.
    To(Section, Option<Section>),
    Swap(Section, Section),
    Add(Section),
}

impl Change {
    pub fn apply(self, app: &mut CullerApp) {
        match self {
            Self::To(section, next) => app.change_column(section, next),
            Self::Swap(a, b) => app.swap_columns(a, b),
            Self::Add(section) => {
                app.add_column(section);
                app.filter_bar.wants_last = true;
            }
        }
    }
}

/// What the longest of `columns` needs. The one for the sharpness, with its note,
/// is lower than the bar can be.
pub fn height(app: &CullerApp, columns: &[Section]) -> f32 {
    let height = |section: &Section| {
        let options = app.summary.options.get(section);
        let options = options.map_or(0, |options| options.values.len());
        let mut height = HEADER + options.min(IN_VIEW) as f32 * ROW;
        if *section == Section::Keywords {
            height += ROW;
        }
        if options > MANY {
            height += SEARCH;
        }
        height
    };
    columns.iter().map(height).fold(0.0, f32::max)
}

/// The height of the scroll bar below the columns, if they need one.
pub fn scroll_bar(ui: &Ui, columns: usize, width: f32) -> f32 {
    match columns as f32 * NARROWEST > width - END {
        true => ui.spacing().scroll.allocated_width(),
        false => 0.0,
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp, state: &mut BarState, area: Rect) -> Option<Change> {
    let shown = app.filter_columns();
    let others: Vec<_> = COLUMNS
        .into_iter()
        .filter(|section| !shown.contains(section))
        .collect();
    let room = area.width() - END;
    let share = (room / shown.len().max(1) as f32).floor();
    // Those that scroll take all of the room if only a sliver of the next one would
    // be in view.
    let whole = (room / NARROWEST).floor();
    let width = match room - whole * NARROWEST < 8.0 {
        true if share < NARROWEST => room / whole,
        _ => share.clamp(NARROWEST, WIDEST),
    };
    let mut change = None;
    let (area, rest) = {
        let all = shown.len() as f32 * width;
        area.split_left_right_at_x(area.left() + all.min(room))
    };
    let mut child = ui.new_child(UiBuilder::new().max_rect(area));
    let scroll = ScrollArea::horizontal()
        .id_salt("columns")
        .auto_shrink(false);
    scroll.show(&mut child, |ui| {
        let size = vec2(shown.len() as f32 * width, ui.available_height());
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());
        for (index, section) in shown.iter().enumerate() {
            let left = all.left() + index as f32 * width;
            let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width, size.y));
            let line = Stroke::new(1.0, theme::SELECTED);
            ui.painter().vline(rect.right() - 0.5, rect.y_range(), line);
            let inside = rect.with_max_x(rect.right() - 1.0);
            let menu = Menu {
                section: *section,
                before: index.checked_sub(1).map(|index| shown[index]),
                after: shown.get(index + 1).copied(),
                others: &others,
            };
            column(ui, app, state, inside, &menu, &mut change);
        }
        if std::mem::take(&mut state.wants_last) {
            let last = all.with_min_x(all.right() - width);
            ui.scroll_to_rect(last, None);
        }
    });
    // Also where a column goes on behind them.
    let line = Stroke::new(1.0, theme::SELECTED);
    ui.painter().vline(rest.left() - 0.5, rest.y_range(), line);
    let size = vec2(END - 4.0, HEADER - 3.0);
    let plus = Rect::from_min_size(rest.min + vec2(2.0, 2.0), size);
    ui.add_enabled_ui(!others.is_empty(), |ui| {
        add_button(ui, plus, &others, &mut change);
    });
    pin(ui, app, plus.translate(vec2(0.0, HEADER)));
    change
}

fn pin(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    let is_pinned = app.settings.pins_filter;
    let name = match is_pinned {
        true => "Clear the filter when another folder is opened",
        false => "Keep the filter when another folder is opened",
    };
    let pin = ui.interact(rect, ui.scope_id().with("pin"), Sense::click());
    marks::finish_button(ui, rect, &pin, name, is_pinned, |painter, at, color| {
        push_pin(painter, at, is_pinned, color);
    });
    if is_clicked(app, &pin.on_hover_text(name)) {
        app.settings.pins_filter = !is_pinned;
    }
}

fn add_button(ui: &mut Ui, rect: Rect, others: &[Section], change: &mut Option<Change>) {
    let response = ui.interact(rect, ui.scope_id().with("add"), Sense::click());
    let name = "Add a column";
    marks::finish_button(
        ui,
        rect,
        &response,
        name,
        false,
        |painter, center, color| {
            let stroke = Stroke::new(1.4, color);
            let (x, y) = (center.x, center.y);
            painter.hline(x - 5.0..=x + 5.0, y, stroke);
            painter.vline(x, y - 5.0..=y + 5.0, stroke);
        },
    );
    give_back_keyboard(&response);
    Popup::menu(&response).show(|ui| {
        if let Some(section) = pick(ui, others) {
            *change = Some(Change::Add(section));
        }
    });
    if !Popup::is_any_open(ui.ctx()) {
        response
            .on_hover_text(name)
            .on_disabled_hover_text("All columns are shown");
    }
}

/// After a click, a key is for the photos again once the menu is closed.
fn give_back_keyboard(response: &Response) {
    if response.clicked_by(PointerButton::Primary) {
        response.surrender_focus();
    }
}

fn pick(ui: &mut Ui, sections: &[Section]) -> Option<Section> {
    let mut picked = None;
    for section in sections {
        if ui.button(section.title()).clicked() {
            picked = Some(*section);
        }
    }
    picked
}

/// The menu of a column: which it is, those beside it, and those that are not
/// shown.
struct Menu<'a> {
    section: Section,
    before: Option<Section>,
    after: Option<Section>,
    others: &'a [Section],
}

impl Menu<'_> {
    fn show(&self, title: &Response, change: &mut Option<Change>) {
        let section = self.section;
        Popup::menu(title).show(|ui| {
            for (text, beside) in [("Move left", self.before), ("Move right", self.after)] {
                let button = Button::new(text);
                let button = ui.add_enabled(beside.is_some(), button);
                if let Some(beside) = beside.filter(|_| button.clicked()) {
                    *change = Some(Change::Swap(section, beside));
                }
            }
            if ui.button("Remove this column").clicked() {
                *change = Some(Change::To(section, None));
            }
            if !self.others.is_empty() {
                ui.separator();
                let text = RichText::new("Show instead");
                ui.label(text.small().color(theme::WEAK_TEXT));
                if let Some(next) = pick(ui, self.others) {
                    *change = Some(Change::To(section, Some(next)));
                }
            }
        });
    }
}

fn column(
    ui: &mut Ui,
    app: &mut CullerApp,
    state: &mut BarState,
    rect: Rect,
    menu: &Menu<'_>,
    change: &mut Option<Change>,
) {
    let section = menu.section;
    let list = state.lists.entry(section).or_default();
    let (title, mut rest) = rect.split_top_bottom_at_y(rect.top() + HEADER);
    let mut take = |height: f32| {
        let (row, below) = rest.split_top_bottom_at_y(rest.top() + height);
        rest = below;
        row
    };
    if section == Section::Keywords {
        let row = take(ROW);
        all_keywords(ui, app, row);
    }
    // Before the search field is there or not, so that it does not push down rows
    // that are on screen already.
    let is_held = list.area.is_some_and(|area| ui.rect_contains_pointer(area));
    if let Some(options) = app.summary.options.get(&section) {
        list.follow(options, app.summary.number, is_held);
    }
    if list.options.values.len() > MANY || !list.search.is_empty() {
        let row = take(SEARCH);
        search_field(ui, section, list, row);
    }
    if section == Section::Sharpness {
        rest = above_note(ui, rest);
    }
    list.area = Some(rest);
    let title = header(ui, title, section, list);
    give_back_keyboard(&title);
    menu.show(&title, change);
    rows(ui, app, section, list, rest);
}

/// A click opens the menu of the column.
fn header(ui: &Ui, rect: Rect, section: Section, list: &List) -> Response {
    let title = section.title();
    // Only one of these, or they would reach the title.
    let note = match (list.is_waiting, list.options.unread) {
        (true, _) => Some("more to list".to_owned()),
        (false, 0) => None,
        // The title is long, and so is the number.
        (false, left) if section == Section::Sharpness => Some(format!("{} left", count(left))),
        (false, unread) => Some(format!("{} to read", count(unread))),
    };
    let response = ui.interact(rect, ui.scope_id().with(("title", section)), Sense::click());
    response.widget_info(|| {
        let text = match &note {
            Some(note) => format!("{title}, {note}"),
            None => title.to_owned(),
        };
        WidgetInfo::labeled(Role::Button, true, text)
    });
    if response.gained_focus() {
        ui.scroll_to_rect(rect, None);
    }
    if ui.is_rect_visible(rect) {
        hover_plate(ui, rect.shrink(1.0), &response);
        let painter = ui.painter();
        let middle = rect.center().y;
        let text = painter.layout_no_wrap(title.to_owned(), theme::body(), theme::TEXT);
        let left = rect.left() + PADDING;
        let arrow = pos2(left + text.size().x + 11.0, middle);
        let at = pos2(left, middle - text.size().y / 2.0);
        painter.galley(at, text, theme::TEXT);
        marks::chevron(painter, arrow, true, theme::WEAK_TEXT);
        if let Some(note) = &note {
            let at = pos2(rect.right() - PADDING, middle);
            let align = Align2::RIGHT_CENTER;
            painter.text(at, align, note, theme::small(), theme::WEAK_TEXT);
        }
    }
    let tip = match (list.is_waiting, list.options.unread) {
        (true, _) => "There are more options. They are listed once the pointer leaves the list.",
        (false, 0) => "Move, change or remove this column",
        (false, unread) => {
            let unread = plural(unread, "photo");
            let work = match section {
                Section::Sharpness => "measured",
                _ => "read",
            };
            let tip = format!("{unread} still to be {work}. Until then they are not counted here.");
            return response.on_hover_text(tip);
        }
    };
    response.on_hover_text(tip)
}

/// Draws a note below the three rows, or at the bottom if they need to scroll.
/// Returns the part above it.
fn above_note(ui: &mut Ui, area: Rect) -> Rect {
    const NOTE: &str = "Measured at the focus point. Slight blur can be missed.";
    let width = area.width() - 2.0 * PADDING;
    let painter = ui.painter();
    let text = painter.layout(NOTE.to_owned(), theme::small(), theme::WEAK_TEXT, width);
    let top = (area.top() + 3.0 * ROW + 5.0).min(area.bottom() - text.size().y - 1.0);
    let place = Rect::from_min_size(pos2(area.left() + PADDING, top), text.size());
    let mut child = ui.new_child(UiBuilder::new().max_rect(place.with_max_x(area.right())));
    child.add(Label::new(text));
    area.with_max_y(top - 1.0)
}

/// The check box above the keywords.
fn all_keywords(ui: &Ui, app: &mut CullerApp, row: Rect) {
    let name = "All keywords";
    let is_checked = app.filter.all_keywords;
    let id = ui.scope_id().with("all keywords");
    let response = ui.interact(row, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, is_checked, name));
    if response.gained_focus() {
        ui.scroll_to_rect(row, None);
    }
    hover_plate(ui, row.shrink2(vec2(1.0, 0.0)), &response);
    let left = tick(ui, row, is_checked);
    let at = pos2(left, row.center().y);
    let align = Align2::LEFT_CENTER;
    ui.painter()
        .text(at, align, name, theme::body(), theme::TEXT);
    let tip = "Show only photos that have every checked keyword. If “No keywords” is \
               checked too, photos without keywords are shown as well.";
    if is_clicked(app, &response.on_hover_text(tip)) {
        app.filter.all_keywords = !is_checked;
    }
}

/// Draws the check box of a row. Returns where its text begins.
fn tick(ui: &Ui, row: Rect, is_checked: bool) -> f32 {
    let left = row.left() + PADDING;
    let center = pos2(left + CHECK_BOX / 2.0, row.center().y);
    let square = Rect::from_center_size(center, vec2(CHECK_BOX, CHECK_BOX));
    check_box(ui.painter(), square, is_checked);
    square.right() + GAP
}

fn search_field(ui: &mut Ui, section: Section, list: &mut List, row: Rect) {
    let place = row.shrink2(vec2(PADDING - 1.0, 3.0));
    let mut search = list.search.clone();
    let hint = match section {
        Section::Keywords => "Find a keyword",
        _ => "Find",
    };
    let field = TextEdit::singleline(&mut search)
        .id_salt((section, "search"))
        .hint_text(hint)
        .align(Align2::LEFT_CENTER);
    let mut child = ui.new_child(UiBuilder::new().max_rect(place));
    let response = child.add_sized(place.size(), field);
    if response.gained_focus() {
        ui.scroll_to_rect(row, None);
    }
    if search != list.search {
        list.look_for(search);
    }
}

fn rows(ui: &mut Ui, app: &mut CullerApp, section: Section, list: &mut List, area: Rect) {
    let mut scroll = ScrollArea::vertical()
        .id_salt((section, "rows"))
        .auto_shrink(false);
    if std::mem::take(&mut list.wants_top) {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    let is_search = !list.search.is_empty();
    let shown = list.shown(section, &app.filter);
    let mut toggled = None;
    let mut child = ui.new_child(UiBuilder::new().max_rect(area));
    scroll.show_viewport(&mut child, |ui, view| {
        let lines = shown.len().max(1);
        let size = vec2(ui.available_width(), lines as f32 * ROW);
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());
        if shown.is_empty() && is_search {
            let line = Rect::from_min_size(all.min, vec2(size.x, ROW));
            let text = RichText::new("Nothing contains this text");
            ui.put(line, Label::new(text.color(theme::WEAK_TEXT)).truncate());
        }
        // One more on each side, for Tab to go to.
        let first = ((view.top() / ROW).max(0.0) as usize).saturating_sub(1);
        let end = (view.bottom() / ROW).max(0.0) as usize + 2;
        for (index, (value, photos)) in shown.iter().enumerate().take(end).skip(first) {
            let top = all.top() + index as f32 * ROW;
            let rect = Rect::from_min_size(pos2(all.left(), top), vec2(size.x, ROW));
            let is_checked = app.filter.is_checked(section, value);
            let response = row(ui, rect, section, value, *photos, is_checked);
            if is_clicked(app, &response) {
                toggled = Some(value.clone());
            }
        }
    });
    if let Some(value) = toggled {
        app.filter.toggle(section, value);
    }
}

/// An option with its number of photos. A click checks it.
fn row(
    ui: &Ui,
    rect: Rect,
    section: Section,
    value: &Value,
    photos: usize,
    is_checked: bool,
) -> Response {
    // Of the value and not of the place, so that the keyboard stays with it.
    let id = ui.scope_id().with(("row", section, format!("{value:?}")));
    let response = ui.interact(rect, id, Sense::click());
    if response.gained_focus() {
        ui.scroll_to_rect(rect, None);
    }
    let name = name(section, value);
    response.widget_info(|| {
        let text = format!("{name} ({})", count(photos));
        WidgetInfo::selected(Role::CheckBox, true, is_checked, text)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    hover_plate(ui, rect.shrink2(vec2(1.0, 0.0)), &response);
    let left = tick(ui, rect, is_checked);
    let painter = ui.painter();
    let photos = painter.layout_no_wrap(count(photos), theme::body(), theme::WEAK_TEXT);
    let number = rect.right() - PADDING - photos.size().x;
    let room = number - GAP - left;
    let shown = match section {
        // The name of the photographer comes first, and often a long text after.
        Section::Copyright => start_of(ui, &name, room),
        _ => marks::shorten(ui, &name, &theme::body(), room),
    };
    let is_short = shown != name;
    let text = painter.layout_no_wrap(shown, theme::body(), theme::TEXT);
    let top = rect.center().y - text.size().y / 2.0;
    painter.galley(pos2(left, top), text, theme::TEXT);
    painter.galley(pos2(number, top), photos, theme::WEAK_TEXT);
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
