//! The filter bar: above the path bar, over the whole width of the window.
//!
//! It is a place to click, not a mode. A click in it leaves the keyboard to the
//! photos, and only the search fields take what is typed.

mod button;
mod choices;
mod columns;
mod names;

use std::collections::BTreeMap;

use culler_core::{Filter, Name, Options, Section, Value};
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Painter, Panel,
    PointerButton, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
    pos2, vec2,
};

use super::marks;
use super::status::count;
use crate::app::{CullerApp, Summary};
use crate::settings::FILTER_HEIGHTS;
use crate::theme;
pub use button::{active, button};

/// What can be a column. The others are in the top row.
pub const COLUMNS: [Section; 14] = [
    Section::FileType,
    Section::Camera,
    Section::Lens,
    Section::Iso,
    Section::Aperture,
    Section::Shutter,
    Section::Focal,
    Section::Keywords,
    Section::Copyright,
    Section::DateCreated,
    Section::DateModified,
    Section::Orientation,
    Section::AspectRatio,
    Section::ColorMode,
];

const TOP: f32 = 32.0;
const FOOTER: f32 = 28.0;
/// The part of the lower edge that can be dragged.
const HANDLE: f32 = 6.0;
/// The path bar and the status bar.
const OTHER_BARS: f32 = 62.0;

/// What the bar lists. The numbers follow at once.
#[derive(Default)]
pub struct BarState {
    lists: BTreeMap<Section, List>,
    /// A column was added, which may be out of view.
    wants_last: bool,
    /// How far the pointer is below the height that it drags.
    grip: f32,
    /// As it was drawn last. 0 before that.
    height: f32,
    /// How much wider the buttons of the top row are for their numbers, 0 if
    /// there is no room for these.
    number: Option<f32>,
}

/// The rows of one section. None may move away from under the pointer, so while
/// it is on them, the same ones stay.
#[derive(Default)]
struct List {
    options: Options,
    /// Which count they are from.
    number: usize,
    /// Other rows are due once the pointer has left.
    is_behind: bool,
    /// Some of those are new.
    is_waiting: bool,
    /// Only values with this in them are listed.
    search: String,
    /// Which of `options` have it. `None` if that has to be found out again:
    /// with thousands of them it is too slow for every frame.
    found: Option<Vec<bool>>,
    wants_top: bool,
    /// Where the rows were in the last frame.
    area: Option<Rect>,
}

impl List {
    fn follow(&mut self, now: &Options, number: usize, is_held: bool) {
        // One without any rows takes them at once.
        let is_held = is_held && !self.options.values.is_empty();
        if self.number == number && (is_held || !self.is_behind) {
            return;
        }
        self.number = number;
        if is_held {
            self.is_waiting = !self.options.recount(now);
            self.is_behind = self.options.values != now.values;
        } else {
            self.options = now.clone();
            self.found = None;
            self.is_waiting = false;
            self.is_behind = false;
        }
    }

    fn look_for(&mut self, search: String) {
        self.search = search;
        self.found = None;
        self.wants_top = true;
    }

    /// The options that have what is searched for, and those that are checked,
    /// since these can always be unchecked.
    fn shown(&mut self, section: Section, filter: &Filter) -> Vec<&(Value, usize)> {
        let search = self.search.trim();
        let found = self.found.get_or_insert_with(|| {
            let has_it = |(value, _): &(Value, usize)| match value {
                _ if search.is_empty() => true,
                Value::Name(name) => name.contains(search),
                _ => Name::new(names::name(section, value)).contains(search),
            };
            self.options.values.iter().map(has_it).collect()
        });
        let options = self.options.values.iter().zip(found);
        options
            .filter(|((value, _), has_it)| **has_it || filter.is_checked(section, value))
            .map(|(option, _)| option)
            .collect()
    }
}

impl BarState {
    fn follow(&mut self, section: Section, summary: &Summary, is_held: bool) {
        if let Some(options) = summary.options.get(&section) {
            let list = self.lists.entry(section).or_default();
            list.follow(options, summary.number, is_held);
        }
    }

    pub fn forget(&mut self, section: Section) {
        self.lists.remove(&section);
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    if !app.shows_filter_bar() {
        return;
    }
    let before = app.filter.clone();
    // At most half of what is left for the photos, however small the window is.
    let room = ((ui.available_height() - OTHER_BARS) / 2.0).floor();
    let greatest = room.clamp(*FILTER_HEIGHTS.start(), *FILTER_HEIGHTS.end());
    let height = app.settings.filter_height.min(greatest);
    let frame = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(8, 0));
    let panel = Panel::top("filter")
        .resizable(false)
        .exact_size(height)
        .frame(frame);
    // Changed below, and `app` with it.
    let mut state = std::mem::take(&mut app.filter_bar);
    // The grid comes after the bar, so it is still as it was.
    if height > std::mem::replace(&mut state.height, height) {
        app.hold_focus();
    }
    panel.show(ui, |ui| {
        let all = ui.max_rect();
        let (top, rest) = all.split_top_bottom_at_y(all.top() + TOP);
        let (rest, handle) = rest.split_top_bottom_at_y(rest.bottom() - HANDLE);
        let (middle, footer) = rest.split_top_bottom_at_y(rest.bottom() - FOOTER);
        let line = Stroke::new(1.0, theme::SELECTED);
        for y in [middle.top(), middle.bottom()] {
            ui.painter().hline(all.x_range().expand(8.0), y, line);
        }
        choices::show(ui, app, &mut state, top);
        let middle = middle.shrink2(vec2(0.0, 1.0));
        let change = columns::show(ui, app, &mut state, middle);
        show_footer(ui, app, footer);
        resize(
            ui,
            app,
            &mut state,
            handle.expand2(vec2(8.0, 0.0)),
            greatest,
        );
        app.filter_bar = state;
        if let Some(change) = change {
            change.apply(app);
        }
        // All of it is used, whatever was drawn.
        ui.advance_cursor_after_rect(all);
    });
    if app.filter != before {
        app.view_changed();
    }
}

/// Whether `response` was clicked and the click was meant for it. The keyboard
/// goes back to the photos then, even if the control had it.
fn is_clicked(app: &CullerApp, response: &Response) -> bool {
    if response.clicked_by(PointerButton::Primary) {
        response.surrender_focus();
        return !app.is_dismissing;
    }
    response.clicked()
}

/// The lower edge, which changes the height.
fn resize(ui: &Ui, app: &mut CullerApp, state: &mut BarState, edge: Rect, greatest: f32) {
    // Not reached with Tab.
    let response = ui.interact(edge, ui.scope_id().with("edge"), Sense::DRAG);
    let pointer = response.interact_pointer_pos();
    if let Some(pointer) = pointer.filter(|_| response.dragged()) {
        let below = pointer.y - (edge.bottom() - app.settings.filter_height.min(greatest));
        if response.drag_started() {
            let origin = ui.input(|input| input.pointer.press_origin());
            state.grip = origin.map_or(0.0, |origin| origin.y - edge.bottom());
        }
        // Pressing it is no change yet: the height that is remembered can be more
        // than there is room for now.
        if response.drag_delta().y != 0.0 {
            let height = (below - state.grip).round();
            app.settings.filter_height = height.clamp(*FILTER_HEIGHTS.start(), greatest);
        }
    }
    if response.hovered() || response.dragged() {
        ui.set_cursor_icon(CursorIcon::ResizeVertical);
        let y = edge.bottom() - 1.0;
        ui.painter()
            .hline(edge.x_range(), y, Stroke::new(2.0, theme::FAINT));
    }
}

/// How many photos are shown, the pin, and the button to clear, from the right.
fn show_footer(ui: &mut Ui, app: &mut CullerApp, row: Rect) {
    // In the middle between the two lines.
    let row = row.translate(vec2(0.0, HANDLE / 2.0));
    let mut right = row.right();
    let mut place = |width: f32| {
        let size = vec2(width, 22.0);
        right -= width;
        let rect = Rect::from_min_size(pos2(right, row.center().y - size.y / 2.0), size);
        right -= 4.0;
        rect
    };
    let id = ui.scope_id();
    let rect = place(50.0);
    ui.add_enabled_ui(app.filter != Filter::default(), |ui| {
        let clear = ui.interact(rect, id.with("clear"), Sense::click());
        let name = "Clear all checks";
        marks::finish_button(ui, rect, &clear, name, false, |painter, at, color| {
            write(painter, at, "Clear", color);
        });
        if is_clicked(app, &clear.on_hover_text(name)) {
            app.filter = Filter::default();
        }
    });

    let is_pinned = app.settings.pins_filter;
    let name = match is_pinned {
        true => "Clear the filter when another folder is opened",
        false => "Keep the filter when another folder is opened",
    };
    let rect = place(54.0);
    let pin = ui.interact(rect, id.with("pin"), Sense::click());
    marks::finish_button(ui, rect, &pin, name, is_pinned, |painter, at, color| {
        push_pin(painter, at - vec2(15.0, 0.0), is_pinned, color);
        write(painter, at + vec2(8.0, 0.0), "Pin", color);
    });
    if is_clicked(app, &pin.on_hover_text(name)) {
        app.settings.pins_filter = !is_pinned;
    }

    let total = app.library.photos().len();
    if total == 0 {
        return;
    }
    let text = match app.filter.is_on() {
        true => {
            let shown = app.selection.visible().len();
            format!("Showing {} of {}", count(shown), count(total))
        }
        false => format!("Showing all {}", count(total)),
    };
    let area = Rect::from_min_max(row.min, pos2(right - 8.0, row.bottom()));
    let layout = Layout::right_to_left(Align::Center);
    let builder = UiBuilder::new().max_rect(area).layout(layout);
    let mut child = ui.new_child(builder);
    child.label(RichText::new(text).color(theme::WEAK_TEXT));
}

fn write(painter: &Painter, center: Pos2, text: &str, color: Color32) {
    let align = Align2::CENTER_CENTER;
    painter.text(center, align, text, theme::body(), color);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_done_again_only_for_other_text_or_options() {
        const CAMERA: Section = Section::Camera;
        let options = |names: &[&str]| Options {
            values: names
                .iter()
                .map(|name| (Value::Name(Name::new(*name)), 1))
                .collect(),
            unread: 0,
        };
        let mut list = List::default();
        list.follow(&options(&["R5", "R6", "X100"]), 1, false);
        let texts = |list: &mut List| -> Vec<String> {
            let shown = list.shown(CAMERA, &Filter::default());
            shown.iter().map(|(v, _)| names::name(CAMERA, v)).collect()
        };
        assert_eq!(texts(&mut list), ["R5", "R6", "X100"]);
        list.look_for("r".to_owned());
        assert!(list.found.is_none());
        assert_eq!(texts(&mut list), ["R5", "R6"]);

        // The same count, and one while the pointer is on the rows.
        let next = options(&["R3", "R5", "X100"]);
        list.follow(&options(&["R5", "R6", "X100"]), 1, false);
        list.follow(&next, 2, true);
        assert!(list.found.is_some());
        assert_eq!(texts(&mut list), ["R5", "R6"]);
        list.follow(&next, 2, false);
        assert!(list.found.is_none());
        assert_eq!(texts(&mut list), ["R3", "R5"]);
    }
}
