//! The filter: ratings and labels in the toolbar, always at hand, and all else in
//! a bar above the path bar, over the whole width of the window.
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
    Color32, CornerRadius, CursorIcon, Frame, Margin, Painter, Panel, PointerButton, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::settings::FILTER_HEIGHTS;
use crate::theme;
pub use button::{active, button};
pub use choices::{Choices, HEIGHT as ROW_HEIGHT};

/// What can be a column. The others are in the toolbar.
pub const COLUMNS: [Section; 16] = [
    Section::Edits,
    Section::Sharpness,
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

/// The part of the lower edge that can be dragged.
const HANDLE: f32 = 6.0;
/// On the left and on the right.
const MARGIN: i8 = 8;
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
    fit: Option<Fit>,
    /// The height is another one now since photos have been read.
    is_by_reading: bool,
}

/// The height that the columns need, without their scroll bar, for when the user has
/// not dragged the edge.
struct Fit {
    height: f32,
    columns: Vec<Section>,
    /// How many photos were read when it was found out, or 0 if some were not.
    photos: usize,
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
    /// For another folder. The height stays until its photos are read, so that it
    /// changes only once.
    pub fn for_next_folder(&mut self) {
        let fit = self.fit.take().map(|fit| Fit { photos: 0, ..fit });
        *self = Self {
            fit,
            ..Self::default()
        };
    }

    /// To be called before the photos of the same folder are read again, when there
    /// may be other ones.
    pub fn read_again(&mut self) {
        if let Some(fit) = &mut self.fit {
            fit.photos = 0;
        }
    }

    /// The height that fits. It changes only with the columns and when photos have
    /// been read, and for the latter not while the pointer is about to click.
    fn fitting(&mut self, ui: &Ui, app: &CullerApp) -> f32 {
        let columns = app.filter_columns();
        let width = ui.available_width() - 2.0 * f32::from(MARGIN);
        let scroll_bar = columns::scroll_bar(ui, columns.len(), width);
        let read = app.photos_if_read();
        let old = self.fit.as_mut().filter(|fit| fit.columns == columns);
        let old = old.map(|fit| {
            // Fewer if some were moved away.
            fit.photos = fit.photos.min(read.unwrap_or(fit.photos));
            (fit.height, read.is_some_and(|read| read > fit.photos))
        });
        if let Some((height, is_due)) = old
            && (!is_due || would_move(ui, app) || !CullerApp::is_at_rest(ui.ctx()))
        {
            return height + scroll_bar;
        }
        self.is_by_reading = old.is_some();
        let height = columns::height(app, &columns) + HANDLE;
        self.fit = Some(Fit {
            height,
            columns,
            photos: read.unwrap_or(0),
        });
        height + scroll_bar
    }

    pub fn forget(&mut self, section: Section) {
        self.lists.remove(&section);
    }
}

/// Whether the pointer is on what another height of the bar would move, or on the
/// bar. The photos are none of that, as they are scrolled by as much.
fn would_move(ui: &Ui, app: &CullerApp) -> bool {
    let pointer = ui.ctx().pointer_hover_pos();
    pointer.is_some_and(|at| at.y >= ui.cursor().top()) && !points_at_photos(ui, app)
}

/// In the gallery. In the filmstrip, the large photo changes its size with the bar.
fn points_at_photos(ui: &Ui, app: &CullerApp) -> bool {
    let pointer = ui.ctx().pointer_hover_pos();
    !app.is_strip() && pointer.is_some_and(|at| app.grid.is_at(at))
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    if !app.shows_filter_bar() {
        return;
    }
    let before = app.filter.clone();
    // At most half of what is left for the photos, however small the window is. The
    // filmstrip needs more for its two rows.
    let most = if app.is_strip() { 0.4 } else { 0.5 };
    let room = ((ui.available_height() - OTHER_BARS) * most).floor();
    let greatest = room.clamp(*FILTER_HEIGHTS.start(), *FILTER_HEIGHTS.end());
    // Changed below, and `app` with it.
    let mut state = std::mem::take(&mut app.filter_bar);
    let height = match app.settings.filter_height {
        Some(height) => height,
        None => state.fitting(ui, app).max(*FILTER_HEIGHTS.start()),
    };
    let height = height.min(greatest);
    let frame = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(MARGIN, 0));
    let panel = Panel::top("filter")
        .resizable(false)
        .exact_size(height)
        .frame(frame);
    // The grid comes after the bar, so it is still as it was.
    let before_it = std::mem::replace(&mut state.height, height);
    if std::mem::take(&mut state.is_by_reading) && points_at_photos(ui, app) {
        app.grid.scroll_by(height - before_it);
    }
    if height > before_it {
        app.hold_focus();
    }
    panel.show(ui, |ui| {
        let all = ui.max_rect();
        let (rest, handle) = all.split_top_bottom_at_y(all.bottom() - HANDLE);
        let change = columns::show(ui, app, &mut state, rest);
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
pub(super) fn is_clicked(app: &CullerApp, response: &Response) -> bool {
    if response.clicked_by(PointerButton::Primary) {
        response.surrender_focus();
        return !app.is_dismissing;
    }
    response.clicked()
}

/// The lower edge, which changes the height. A double click on it goes back to the
/// one that fits.
fn resize(ui: &Ui, app: &mut CullerApp, state: &mut BarState, edge: Rect, greatest: f32) {
    // Not reached with Tab.
    let response = ui.interact(edge, ui.scope_id().with("edge"), Sense::DRAG);
    let pointer = response.interact_pointer_pos();
    if let Some(pointer) = pointer.filter(|_| response.dragged()) {
        let below = pointer.y - (edge.bottom() - state.height);
        if response.drag_started() {
            let origin = ui.input(|input| input.pointer.press_origin());
            state.grip = origin.map_or(0.0, |origin| origin.y - edge.bottom());
        }
        // Pressing it is no change yet: the height that is remembered can be more
        // than there is room for now.
        if response.drag_delta().y != 0.0 {
            let height = (below - state.grip).round();
            let height = height.clamp(*FILTER_HEIGHTS.start(), greatest);
            app.settings.filter_height = Some(height);
        }
    }
    let is_double = ui.input(|input| {
        let pointer = &input.pointer;
        pointer.button_double_clicked(PointerButton::Primary)
    });
    if is_double && response.contains_pointer() && !app.is_dismissing {
        app.settings.filter_height = None;
        state.fit = None;
    }
    if response.hovered() || response.dragged() {
        ui.set_cursor_icon(CursorIcon::ResizeVertical);
        let y = edge.bottom() - 1.0;
        ui.painter()
            .hline(edge.x_range(), y, Stroke::new(2.0, theme::FAINT));
    }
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
