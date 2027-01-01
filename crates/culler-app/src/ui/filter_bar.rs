//! The filter: ratings and labels in the toolbar, always at hand, and all else in
//! “More filters”, a section of the left panel that is always below the folders.
//!
//! It is a place to click, not a mode. A click in it leaves the keyboard to the
//! photos, and only the search fields take what is typed.

mod button;
mod choices;
mod groups;
mod names;

use std::collections::BTreeMap;
use std::sync::Arc;

use culler_core::{Filter, Name, Options, Section, Value};
use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Galley, Painter, PointerButton, Pos2, Rangef, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, vec2,
};

use super::{marks, status};
use crate::app::CullerApp;
use crate::settings::Settings;
use crate::theme;
pub use button::{active, show as toolbar};
pub use choices::{Choices, HEIGHT as ROW_HEIGHT};

/// What can be a group. The others are in the toolbar.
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

/// How many options a group shows until the user wants all.
const FEW: usize = 8;
/// The line above the section, which can be dragged.
const HANDLE: f32 = 6.0;
/// With only its title.
const LOW: f32 = HANDLE + groups::TITLE;
/// Room for a group with three options.
const LEAST: f32 = LOW + groups::HEADER + 3.0 * groups::ROW + 1.0;
/// Room for three folders, below the tabs and what is above the favorites.
const LEAST_FOLDERS: f32 = 156.0;

/// What the section lists. The numbers follow at once.
#[derive(Default)]
pub struct SectionState {
    lists: BTreeMap<Section, List>,
    /// A group to bring into view.
    wants: Option<Section>,
    /// Where the last group ended in the last frame.
    end: Option<f32>,
    /// The line is dragged.
    pull: Option<Pull>,
    /// The last click changed what is under the pointer, so the second half of a
    /// double click is not for what is there now.
    has_replaced: bool,
}

/// How it was when the drag of the line began.
#[derive(Clone, Copy)]
struct Pull {
    /// How far the pointer is below the line.
    grip: f32,
    share: f32,
    was_low: bool,
}

/// The rows of one group. None may move away from under the pointer, so while it
/// is on them or on a group below, the same ones stay.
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
    /// More than a few, if there are.
    shows_all: bool,
    /// Those that were shown last, if they were only a few of all.
    few: Vec<Value>,
    /// Where the rows were in the last frame.
    place: Option<Rangef>,
    /// The option that had the keyboard then. It stays also without its check,
    /// or the next key would be for the photos.
    focused: Option<Value>,
}

impl List {
    fn follow(&mut self, now: &Options, number: usize, is_held: bool) {
        let is_listed = |value: &Value| now.values.iter().any(|(other, _)| other == value);
        let is_held = is_held || self.focused.as_ref().is_some_and(|value| !is_listed(value));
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
        self.few.clear();
    }

    /// The options that have what is searched for, and those that are checked,
    /// since these can always be unchecked, and the one with the keyboard. Only a
    /// few, unless the user wants all. Also how many these are.
    fn shown(
        &mut self,
        section: Section,
        filter: &Filter,
        is_held: bool,
    ) -> (Vec<&(Value, usize)>, usize) {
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
        let focused = self.focused.as_ref();
        let stays = |option: &(Value, usize)| {
            filter.is_checked(section, &option.0) || focused == Some(&option.0)
        };
        let all: Vec<_> = options
            .filter(|(option, has_it)| **has_it || stays(option))
            .map(|(option, _)| option)
            .collect();
        let count = all.len();
        if self.shows_all || count <= FEW {
            self.few.clear();
            return (all, count);
        }
        if !is_held || self.few.is_empty() {
            let staying = all.iter().filter(|option| stays(option)).count();
            let mut room = FEW.saturating_sub(staying);
            let few = all.iter().filter(|option| {
                let has_room = !stays(option) && room > 0;
                room -= usize::from(has_room);
                has_room || stays(option)
            });
            self.few = few.map(|(value, _)| value.clone()).collect();
        }
        let is_shown = |option: &&(Value, usize)| self.few.contains(&option.0) || stays(option);
        (all.into_iter().filter(is_shown).collect(), count)
    }
}

impl SectionState {
    pub fn forget(&mut self, section: Section) {
        self.lists.remove(&section);
    }
}

/// Divides the left panel. The section takes the lower part where it is for.
pub fn split(app: &CullerApp, panel: Rect) -> (Rect, Option<Rect>) {
    if !app.has_more_filters() {
        return (panel, None);
    }
    let height = match app.settings.folds_more_filters {
        true => LOW,
        false => height(app.settings.filter_share, panel.height()),
    };
    let (folders, section) = panel.split_top_bottom_at_y(panel.bottom() - height);
    (folders, Some(section))
}

/// Of the section, in a panel that is `room` high. Where there is not enough for
/// both, each gives up its part.
fn height(share: f32, room: f32) -> f32 {
    let most = room - LEAST_FOLDERS;
    let height = match most < LEAST {
        true => room * LEAST / (LEAST + LEAST_FOLDERS),
        false => (room * share).clamp(LEAST, most),
    };
    height.round()
}

/// The section at `area`, which is the lower part of `panel`.
pub fn show(ui: &mut Ui, app: &mut CullerApp, panel: Rect, area: Rect) {
    let before = app.filter.clone();
    let mut ui = ui.new_child(UiBuilder::new().id_salt("more filters").max_rect(area));
    ui.shrink_clip_rect(area);
    ui.spacing_mut().item_spacing.y = 0.0;
    let (line, rest) = area.split_top_bottom_at_y(area.top() + HANDLE);
    let title = area.with_max_y(rest.top() + groups::TITLE);
    ui.painter()
        .rect_filled(title, CornerRadius::ZERO, theme::GRID);
    // Changed below, and `app` with it.
    let mut state = std::mem::take(&mut app.filter_bar);
    let change = groups::show(&mut ui, app, &mut state, rest);
    move_line(&ui, app, &mut state, panel, line);
    app.filter_bar = state;
    if let Some(change) = change {
        change.apply(app);
    }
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

/// The line between the folders and the section. A double click on it goes back to
/// half and half.
fn move_line(ui: &Ui, app: &mut CullerApp, state: &mut SectionState, panel: Rect, line: Rect) {
    // Not reached with Tab.
    let response = ui.interact(line, ui.scope_id().with("line"), Sense::DRAG);
    let pointer = response.interact_pointer_pos();
    if let Some(pointer) = pointer.filter(|_| response.dragged()) {
        if response.drag_started() {
            let origin = ui.input(|input| input.pointer.press_origin());
            state.pull = Some(Pull {
                grip: origin.map_or(0.0, |origin| origin.y - line.top()),
                share: app.settings.filter_share,
                was_low: app.settings.folds_more_filters,
            });
        }
        // Pressing it is no change yet: there may be less room now than for the
        // share that is remembered.
        if let Some(pull) = state.pull.filter(|_| response.drag_delta().y != 0.0) {
            let wanted = panel.bottom() - (pointer.y - pull.grip);
            let room = panel.height();
            let share = height(wanted / room, room) / room;
            let is_low = wanted < (LOW + height(0.0, room)) / 2.0;
            app.settings.folds_more_filters = is_low;
            app.settings.filter_share = match (is_low, pull.was_low) {
                // That height comes back when it is opened.
                (true, _) => pull.share,
                (false, true) => share.max(pull.share),
                (false, false) => share,
            };
        }
    }
    let is_double = ui.input(|input| {
        let pointer = &input.pointer;
        pointer.button_double_clicked(PointerButton::Primary)
    });
    if is_double && response.contains_pointer() && !app.is_dismissing {
        app.settings.filter_share = Settings::default().filter_share;
        app.settings.folds_more_filters = false;
    }
    let is_active = response.hovered() || response.dragged();
    if is_active {
        ui.set_cursor_icon(CursorIcon::ResizeVertical);
    }
    let (width, color) = match is_active {
        true => (2.0, theme::FAINT),
        false => (1.0, theme::SELECTED),
    };
    let y = line.top() + width / 2.0;
    ui.painter()
        .hline(line.x_range(), y, Stroke::new(width, color));
}

/// How many checks are on, on a plate that stands out.
struct Badge {
    number: Arc<Galley>,
    size: Vec2,
}

impl Badge {
    /// `None` without checks.
    fn new(painter: &Painter, checks: usize) -> Option<Self> {
        if checks == 0 {
            return None;
        }
        let number = painter.layout_no_wrap(status::count(checks), theme::small(), theme::LINE);
        let size = vec2((number.size().x + 9.0).max(16.0), 16.0);
        Some(Self { number, size })
    }

    fn show(self, painter: &Painter, center: Pos2) {
        let plate = Rect::from_center_size(center, self.size);
        painter.rect_filled(plate, 8.0, theme::ACCENT);
        let at = Align2::CENTER_CENTER.anchor_size(center, self.number.size());
        painter.galley(at.min, self.number, theme::LINE);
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
    fn both_parts_of_the_panel_stay_usable() {
        assert_eq!(height(0.5, 600.0), 300.0);
        assert_eq!(height(0.9, 449.0), 449.0 - LEAST_FOLDERS);
        assert_eq!(height(0.1, 449.0), LEAST);
        // Lower than any window is.
        for room in [40.0, 150.0, 270.0] {
            let part = height(0.5, room) / room;
            assert!((0.4..0.5).contains(&part), "{room}: {part}");
        }
    }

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
            let (shown, _) = list.shown(CAMERA, &Filter::default(), false);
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
