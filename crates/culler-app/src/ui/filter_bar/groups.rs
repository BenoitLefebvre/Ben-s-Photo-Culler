//! The groups under “More filters”, one for each section that the user has chosen.

use culler_core::{Section, Value};
use eframe::egui::{
    Align2, Button, Galley, Label, PointerButton, Popup, Pos2, Rangef, Rect, Response, RichText,
    Role, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

use super::super::{marks, status::count, status::plural};
use super::{
    Badge, COLUMNS, List, SectionState, button::in_section, check_box, hover_plate, is_clicked,
    names::name, push_pin,
};
use crate::app::CullerApp;
use crate::theme;

/// The row with the name of it all, which does not scroll.
pub const TITLE: f32 = 24.0;
pub const HEADER: f32 = 25.0;
pub const ROW: f32 = 22.0;
const SEARCH: f32 = 28.0;
/// Below the last row of a group.
const SPACE: f32 = 5.0;
/// With more options than this, there is a field to find one.
const MANY: usize = 12;
/// How many rows are drawn beyond those in view, for Tab to go to.
const SPARE: usize = 2;
const PADDING: f32 = 7.0;
const CHECK_BOX: f32 = 14.0;
const GAP: f32 = 7.0;
/// Of a small button in a title.
const BUTTON: f32 = 24.0;

/// What the user wants to do with the groups.
pub enum Change {
    /// To another section, or away.
    To(Section, Option<Section>),
    Swap(Section, Section),
    Add(Section),
}

impl Change {
    pub fn apply(self, app: &mut CullerApp) {
        match self {
            Self::To(section, next) => app.change_group(section, next),
            Self::Swap(a, b) => app.swap_groups(a, b),
            Self::Add(section) => {
                app.add_group(section);
                app.filter_bar.wants = Some(section);
            }
        }
    }
}

pub fn show(
    ui: &mut Ui,
    app: &mut CullerApp,
    state: &mut SectionState,
    area: Rect,
) -> Option<Change> {
    let shown = app.filter_groups();
    let others: Vec<_> = COLUMNS
        .into_iter()
        .filter(|section| !shown.contains(section))
        .collect();
    let mut change = None;
    let (title, rest) = area.split_top_bottom_at_y(area.top() + TITLE);
    // A click on the title opens it. The groups come with the next frame, or they
    // would take this click for one of their own.
    let is_low = app.settings.folds_more_filters;
    title_row(ui, app, state, title, &others, &mut change);
    if is_low {
        return change;
    }
    let mut child = ui.new_child(UiBuilder::new().id_salt("groups").max_rect(rest));
    let scroll = ScrollArea::vertical().auto_shrink(false);
    scroll.show(&mut child, |ui| {
        let all = ui.max_rect();
        let view = ui.clip_rect();
        // As they were drawn last.
        let on_groups = all
            .with_max_y(state.end.unwrap_or(all.top()))
            .intersect(view);
        let pointer = ui.ctx().pointer_hover_pos();
        let pointer = pointer.filter(|_| ui.rect_contains_pointer(on_groups));
        let is_repeated = ui.input(|input| {
            let pointer = &input.pointer;
            pointer.button_double_clicked(PointerButton::Primary)
                || pointer.button_triple_clicked(PointerButton::Primary)
        });
        let is_clicked = ui.input(|input| input.pointer.primary_clicked());
        state.has_replaced &= is_repeated || !is_clicked;
        let holds = pointer.map(|at| Hold {
            at,
            is_on_rows: shown.iter().any(|section| {
                let list = state.lists.get(section);
                let is_keywords = *section == Section::Keywords;
                list.is_some_and(|list| {
                    list.has_rows_at_or_below(at.y) || is_keywords && list.is_just_above_rows(at.y)
                })
            }),
        });
        let mut page = Page {
            left: all.left(),
            width: ui.available_width(),
            y: all.top(),
        };
        if shown.is_empty() {
            let row = page.take(HEADER).shrink2(vec2(PADDING, 0.0));
            let text = RichText::new("“+” adds a group").color(theme::WEAK_TEXT);
            ui.put(row, Label::new(text).truncate());
        }
        for (index, section) in shown.iter().enumerate() {
            let menu = Menu {
                section: *section,
                before: index.checked_sub(1).map(|index| shown[index]),
                after: shown.get(index + 1).copied(),
                others: &others,
            };
            let top = page.y;
            group(ui, app, state, &mut page, holds, &menu, &mut change);
            if state.wants == Some(*section) {
                state.wants = None;
                let bottom = page.y.min(top + view.height());
                let whole = Rect::from_min_max(pos2(all.left(), top), pos2(all.left(), bottom));
                ui.scroll_to_rect(whole, None);
            }
            let line = Stroke::new(1.0, theme::SELECTED);
            let ends = all.left()..=all.left() + page.width;
            ui.painter().hline(ends, page.y - 0.5, line);
        }
        state.end = Some(page.y);
        let used = vec2(page.width, page.y - all.top());
        ui.advance_cursor_after_rect(Rect::from_min_size(all.min, used));
    });
    change
}

/// The pointer is on the groups, and nothing may move away from under it.
#[derive(Clone, Copy)]
struct Hold {
    at: Pos2,
    /// There are rows under it or further down. Without any, a group that is still
    /// empty can be filled.
    is_on_rows: bool,
}

impl List {
    fn has_rows_at_or_below(&self, y: f32) -> bool {
        !self.options.values.is_empty() && self.place.is_some_and(|place| place.max > y)
    }

    /// On “All keywords”, which is there even without keywords.
    fn is_just_above_rows(&self, y: f32) -> bool {
        let is_above = |place: Rangef| (place.min - ROW..place.min).contains(&y);
        self.place.is_some_and(is_above)
    }
}

/// Hands out rows from the top down.
struct Page {
    left: f32,
    width: f32,
    y: f32,
}

impl Page {
    fn take(&mut self, height: f32) -> Rect {
        let rect = Rect::from_min_size(pos2(self.left, self.y), vec2(self.width, height));
        self.y += height;
        rect
    }
}

fn title_row(
    ui: &mut Ui,
    app: &mut CullerApp,
    state: &mut SectionState,
    row: Rect,
    others: &[Section],
    change: &mut Option<Change>,
) {
    const NAME: &str = "More filters";
    let middle = row.center().y;
    let size = vec2(BUTTON, 20.0);
    let place = |from_right: f32| {
        let center = pos2(row.right() - 4.0 - (from_right + 0.5) * BUTTON, middle);
        Rect::from_center_size(center, size)
    };
    if app.settings.folds_more_filters {
        opener(ui, app, state, row.with_max_x(place(1.0).left()), NAME);
    } else {
        let at = pos2(row.left() + PADDING, middle);
        let color = theme::WEAK_TEXT;
        ui.painter()
            .text(at, Align2::LEFT_CENTER, NAME, theme::body(), color);
    }
    ui.add_enabled_ui(!others.is_empty(), |ui| {
        add_button(ui, place(1.0), others, change);
    });
    pin(ui, app, place(0.0));
}

/// The title while nothing else is shown: a click opens the section.
fn opener(ui: &Ui, app: &mut CullerApp, state: &mut SectionState, rect: Rect, name: &str) {
    let checks = in_section(&app.filter).count();
    let response = ui.interact(rect, ui.scope_id().with("title"), Sense::click());
    response.widget_info(|| {
        let text = match checks {
            0 => name.to_owned(),
            _ => format!("{name}, {} checked", count(checks)),
        };
        WidgetInfo::labeled(Role::Button, true, text)
    });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(false));
    hover_plate(ui, rect.shrink(1.0), &response);
    let painter = ui.painter();
    let middle = rect.center().y;
    let arrow = pos2(rect.left() + PADDING + CHECK_BOX / 2.0, middle);
    marks::chevron(painter, arrow, false, theme::WEAK_TEXT);
    let at = pos2(rect.left() + PADDING + CHECK_BOX + GAP, middle);
    painter.text(at, Align2::LEFT_CENTER, name, theme::body(), theme::TEXT);
    if let Some(badge) = Badge::new(painter, checks) {
        let center = pos2(rect.right() - 2.0 - badge.size.x / 2.0, middle);
        badge.show(painter, center);
    }
    if is_clicked(app, &response) {
        app.settings.folds_more_filters = false;
        // Its groups are where the title was.
        state.has_replaced = true;
    }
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
    let name = "Add a group";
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
            .on_disabled_hover_text("All groups are shown");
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

/// The menu of a group: which it is, those beside it, and those that are not
/// shown.
struct Menu<'a> {
    section: Section,
    before: Option<Section>,
    after: Option<Section>,
    others: &'a [Section],
}

impl Menu<'_> {
    fn show(&self, ui: &Ui, rect: Rect, change: &mut Option<Change>) {
        let section = self.section;
        let id = ui.scope_id().with(("menu", section));
        let button = ui.interact(rect, id, Sense::click());
        if button.gained_focus() {
            ui.scroll_to_rect(rect, None);
        }
        let name = format!("Change the group {}", section.title());
        marks::finish_button(ui, rect, &button, &name, false, marks::dots);
        give_back_keyboard(&button);
        Popup::menu(&button).show(|ui| {
            for (text, beside) in [("Move up", self.before), ("Move down", self.after)] {
                let button = Button::new(text);
                let button = ui.add_enabled(beside.is_some(), button);
                if let Some(beside) = beside.filter(|_| button.clicked()) {
                    *change = Some(Change::Swap(section, beside));
                }
            }
            if ui.button("Remove this group").clicked() {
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
        if !Popup::is_any_open(ui.ctx()) {
            button.on_hover_text("Move, change or remove this group");
        }
    }
}

fn group(
    ui: &mut Ui,
    app: &mut CullerApp,
    state: &mut SectionState,
    page: &mut Page,
    hold: Option<Hold>,
    menu: &Menu<'_>,
    change: &mut Option<Change>,
) {
    let section = menu.section;
    let list = state.lists.entry(section).or_default();
    let is_folded = app.is_folded(section);
    // Before the title, which says what is new, and before the search field is there
    // or not, so that it does not push down rows that are on screen already.
    let is_held = match (hold, list.place) {
        (Some(hold), Some(place)) => {
            let is_empty = list.options.values.is_empty();
            hold.at.y >= place.min && (hold.is_on_rows || !is_empty)
        }
        _ => false,
    };
    if let Some(options) = app.summary.options.get(&section) {
        list.follow(options, app.summary.number, is_held && !is_folded);
    }
    let (title, more) = {
        let row = page.take(HEADER);
        row.split_left_right_at_x(row.right() - BUTTON - 2.0)
    };
    let checks = app.filter.checked(section).len();
    let title = header(ui, title, section, list, is_folded.then_some(checks));
    if is_clicked(app, &title) && !is_late(&title, state.has_replaced) {
        app.toggle_fold(section);
    }
    let more = Rect::from_center_size(more.center() - vec2(1.0, 0.0), vec2(BUTTON, 20.0));
    menu.show(ui, more, change);
    if is_folded {
        list.place = None;
        list.focused = None;
        return;
    }
    if section == Section::Keywords {
        all_keywords(ui, app, page.take(ROW), state.has_replaced);
    }
    if list.options.values.len() > MANY || !list.search.is_empty() {
        search_field(ui, section, list, page.take(SEARCH));
    }
    let top = page.y;
    match rows(ui, app, section, list, page, is_held, state.has_replaced) {
        Some(More::All) => state.has_replaced = true,
        Some(More::Few) => {
            state.has_replaced = true;
            state.wants = Some(section);
        }
        None => {}
    }
    list.place = Some(Rangef::new(top, page.y));
    if section == Section::Sharpness {
        note(ui, page);
    }
    page.take(SPACE);
}

/// A click folds the group, or opens it. `folded` is how many checks are on in it
/// if it is folded.
fn header(ui: &Ui, rect: Rect, section: Section, list: &List, folded: Option<usize>) -> Response {
    let title = section.title();
    let note = match (folded, list.is_waiting, list.options.unread) {
        (Some(0), ..) | (None, false, 0) => None,
        (Some(checks), ..) => Some(format!("{} checked", count(checks))),
        (None, true, _) => Some("more to list".to_owned()),
        // It is measured, not only read.
        (None, false, left) if section == Section::Sharpness => {
            Some(format!("{} left", count(left)))
        }
        (None, false, unread) => Some(format!("{} to read", count(unread))),
    };
    let id = ui.scope_id().with(("title", section));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let text = match &note {
            Some(note) => format!("{title}, {note}"),
            None => title.to_owned(),
        };
        WidgetInfo::labeled(Role::Button, true, text)
    });
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_expanded(folded.is_none());
    });
    if response.gained_focus() {
        ui.scroll_to_rect(rect, None);
    }
    let mut is_short = false;
    if ui.is_rect_visible(rect) {
        hover_plate(ui, rect.shrink(1.0), &response);
        let painter = ui.painter();
        let middle = rect.center().y;
        // Above the check boxes, and the name above theirs.
        let arrow = pos2(rect.left() + PADDING + CHECK_BOX / 2.0, middle);
        marks::chevron(painter, arrow, folded.is_none(), theme::WEAK_TEXT);
        let left = rect.left() + PADDING + CHECK_BOX + GAP;
        let checks = folded.filter(|checks| *checks > 0);
        let badge = Badge::new(painter, checks.unwrap_or(0));
        let taken = badge.as_ref().map_or(0.0, |badge| badge.size.x + 6.0);
        let end = rect.right() - taken;
        let text = marks::shorten(ui, title, &theme::body(), end - left);
        is_short = text != title;
        let text = painter.layout_no_wrap(text, theme::body(), theme::TEXT);
        let name_end = left + text.size().x;
        painter.galley(pos2(left, middle - text.size().y / 2.0), text, theme::TEXT);
        if let Some(badge) = badge {
            let center = pos2(rect.right() - 2.0 - badge.size.x / 2.0, middle);
            badge.show(painter, center);
        } else if let Some(note) = &note {
            // The status bar has the number too, when it matters.
            let note = painter.layout_no_wrap(note.clone(), theme::small(), theme::WEAK_TEXT);
            let at = pos2(end - 2.0 - note.size().x, middle - note.size().y / 2.0);
            if at.x >= name_end + GAP {
                painter.galley(at, note, theme::WEAK_TEXT);
            }
        }
    }
    let tip = match (folded, list.is_waiting, list.options.unread) {
        (None, true, _) => {
            "There are more options. They are listed once the pointer leaves the list.".to_owned()
        }
        // Another tip would only cover the options.
        (Some(_), ..) | (None, false, 0) if !is_short => return response,
        (Some(_), ..) | (None, false, 0) => title.to_owned(),
        (None, false, unread) => {
            let unread = plural(unread, "photo");
            let work = match section {
                Section::Sharpness => "measured",
                _ => "read",
            };
            format!("{unread} still to be {work}. Until then they are not counted here.")
        }
    };
    response.on_hover_text(tip)
}

/// What the sharpness is worth.
fn note(ui: &mut Ui, page: &mut Page) {
    const NOTE: &str = "Measured at the focus point. Slight blur can be missed.";
    let width = page.width - 2.0 * PADDING;
    let painter = ui.painter();
    let text: Arc<Galley> =
        painter.layout(NOTE.to_owned(), theme::small(), theme::WEAK_TEXT, width);
    let row = page.take(text.size().y + 8.0);
    let place = row.shrink2(vec2(PADDING, 4.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(place));
    child.add(Label::new(text));
}

/// The check box above the keywords.
fn all_keywords(ui: &Ui, app: &mut CullerApp, row: Rect, has_replaced: bool) {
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
    let response = response.on_hover_text(tip);
    if is_clicked(app, &response) && !is_late(&response, has_replaced) {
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

/// Whether this click was for what was here before: the second half of a double
/// click on the button that has made the list longer or shorter, or on the title
/// that has opened the section.
fn is_late(response: &Response, has_replaced: bool) -> bool {
    has_replaced && (response.double_clicked() || response.triple_clicked())
}

/// What the button below the options was clicked for.
enum More {
    All,
    Few,
}

/// The options, and below them the button for all of them if they are many.
fn rows(
    ui: &mut Ui,
    app: &mut CullerApp,
    section: Section,
    list: &mut List,
    page: &mut Page,
    is_held: bool,
    has_replaced: bool,
) -> Option<More> {
    let is_search = !list.search.is_empty();
    let shows_all = list.shows_all;
    let (shown, all) = list.shown(section, &app.filter, is_held);
    let area = page.take(shown.len() as f32 * ROW);
    if shown.is_empty() && is_search {
        let line = page.take(ROW).shrink2(vec2(PADDING, 0.0));
        let text = RichText::new("Nothing contains this text");
        ui.put(line, Label::new(text.color(theme::WEAK_TEXT)).truncate());
    }
    let clip = ui.clip_rect();
    let before = |y: f32| ((y - area.top()) / ROW).max(0.0) as usize;
    let first = before(clip.top()).saturating_sub(SPARE);
    let end = before(clip.bottom()) + 1 + SPARE;
    let mut toggled = None;
    let mut focused = None;
    for (index, (value, photos)) in shown.iter().enumerate().take(end).skip(first) {
        let top = area.top() + index as f32 * ROW;
        let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), ROW));
        let is_checked = app.filter.is_checked(section, value);
        let response = row(ui, rect, section, value, *photos, is_checked);
        if is_clicked(app, &response) && !is_late(&response, has_replaced) {
            toggled = Some(value.clone());
        }
        if response.has_focus() {
            focused = Some(value.clone());
        }
    }
    let is_long = shown.len() < all || (shows_all && all > super::FEW);
    list.focused = focused;
    if let Some(value) = toggled {
        app.filter.toggle(section, value);
    }
    if !is_long {
        return None;
    }
    let text = match shows_all {
        true => "Show fewer".to_owned(),
        false => format!("Show all {}", count(all)),
    };
    let button = more_button(ui, page.take(ROW), section, &text);
    if !is_clicked(app, &button) || is_late(&button, has_replaced) {
        return None;
    }
    list.shows_all = !shows_all;
    Some(if shows_all { More::Few } else { More::All })
}

fn more_button(ui: &Ui, row: Rect, section: Section, text: &str) -> Response {
    let id = ui.scope_id().with(("all", section));
    let response = ui.interact(row, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    if response.gained_focus() {
        ui.scroll_to_rect(row, None);
    }
    if ui.is_rect_visible(row) {
        hover_plate(ui, row.shrink2(vec2(1.0, 0.0)), &response);
        let color = match response.hovered() {
            true => theme::TEXT,
            false => theme::WEAK_TEXT,
        };
        let at = pos2(row.left() + PADDING + CHECK_BOX + GAP, row.center().y);
        ui.painter()
            .text(at, Align2::LEFT_CENTER, text, theme::body(), color);
    }
    response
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
        Section::Lens => shorten_lens(ui, &name, room),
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

/// Shortens the name of a lens behind the focal length, which tells it from others.
fn shorten_lens(ui: &Ui, name: &str, room: f32) -> String {
    let font = theme::body();
    ui.fonts_mut(|fonts| shorten_lens_with(name, room, |letter| fonts.glyph_width(&font, letter)))
        .unwrap_or_else(|| marks::shorten(ui, name, &font, room))
}

/// `None` for a name without a focal length.
fn shorten_lens_with(
    name: &str,
    room: f32,
    mut measure: impl FnMut(char) -> f32,
) -> Option<String> {
    let letters: Vec<_> = name
        .chars()
        .map(|letter| (letter, measure(letter)))
        .collect();
    if letters.iter().map(|(_, width)| width).sum::<f32>() <= room {
        return Some(name.to_owned());
    }
    let focal = letters.windows(3).position(|part| {
        let [(a, _), (b, _), (c, _)] = part else {
            return false;
        };
        a.is_ascii_digit() && b.eq_ignore_ascii_case(&'m') && c.eq_ignore_ascii_case(&'m')
    })?;
    let (start, rest) = letters.split_at(focal + 3);
    let mut left = room - measure('…');
    let mut fits = |letter: &&(char, f32)| {
        left -= letter.1;
        left >= 0.0
    };
    let first: String = start.iter().take_while(&mut fits).map(|it| it.0).collect();
    let end = rest.iter().rev().take_while(&mut fits).count();
    let last: String = rest[rest.len() - end..].iter().map(|it| it.0).collect();
    Some(format!("{}…{}", first.trim_end(), last.trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_lens_name_keeps_the_focal_length() {
        let short = |name: &str, room| shorten_lens_with(name, room, |_| 1.0);
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(short("RF 24-70mm F2.8 L", 17.0), some("RF 24-70mm F2.8 L"));
        assert_eq!(short("RF 24-70mm F2.8 L", 15.0), some("RF 24-70mm….8 L"));
        assert_eq!(short("RF 24-70mm F2.8 L", 11.0), some("RF 24-70mm…"));
        // The start of it, if there is no room for more.
        assert_eq!(short("RF 70-200mm F2.8 L", 9.0), some("RF 70-20…"));
        assert_eq!(short("RF 70-200mm F2.8 L", 0.0), some("…"));
        assert_eq!(short("EF70-200MM f/4", 13.0), some("EF70-200MM…/4"));
        assert_eq!(short("A lens without numbers", 9.0), None);
    }
}
