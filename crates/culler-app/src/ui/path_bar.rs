//! The path of the open folder, above the panels. Each part opens its folder.

use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use eframe::egui::{
    Align, Align2, Button, Color32, CornerRadius, Layout, Popup, Rect, Response, Role, Sense, Ui,
    WidgetInfo, pos2, vec2,
};

use super::{drag, folders, icon, marks, photo_menu};
use crate::app::{CullerApp, Mode};
use crate::theme;
use crate::tree::Root;
use crate::words::said;

const HEIGHT: f32 = 22.0;
/// Around the name of a part.
const PADDING: f32 = 5.0;
/// Between two parts, for the arrow.
const GAP: f32 = 12.0;
const MORE: f32 = 24.0;
/// For the button with the menu of the selected photos, at the right end.
const MENU: f32 = 32.0;
/// The width of each button before the path.
const BUTTON: f32 = 26.0;
/// How long a turn of its arrow takes, in seconds, and how long each step.
const TURN: f64 = 1.0;
const STEP: Duration = Duration::from_millis(33);
/// If there is not enough room, longer names are shortened to this first.
const LONG: f32 = 240.0;
const ICON: f32 = icon::SMALL + 4.0;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    ui.horizontal(|ui| {
        ui.set_height(HEIGHT);
        ui.spacing_mut().item_spacing.x = 0.0;
        let parent = app.parent();
        let clicked = ui.add_enabled_ui(parent.is_some(), |ui| {
            let name = &said("Go to the parent folder (Cmd+Up)");
            let size = vec2(BUTTON, HEIGHT);
            marks::button(ui, size, name, false, marks::up).clicked()
        });
        if let Some(parent) = parent.filter(|_| clicked.inner && !app.is_dismissing) {
            app.go_to(parent);
        }
        let is_open = app.settings.last_folder.is_some();
        ui.add_enabled_ui(is_open, |ui| refresh(ui, app));
        ui.add_space(6.0);
        // The bar above a large photo has it too.
        let has_menu = app.mode == Mode::Grid;
        let end = if has_menu { MENU } else { 0.0 };
        let room = (ui.available_width() - end).max(0.0);
        if let Some(folder) = app.settings.last_folder.clone() {
            path(ui, app, app.tree.parts(&folder), room);
        }
        if has_menu {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Without a selection, it still has what is about all of them.
                let has_photos = !app.library.photos().is_empty();
                ui.add_enabled_ui(has_photos, |ui| photo_menu::button(ui, app));
            });
        }
    });
}

/// Tab goes past it: there is a key for it.
fn refresh(ui: &mut Ui, app: &mut CullerApp) {
    let name = &said("Refresh (Cmd+R)");
    let (rect, response) = ui.allocate_exact_size(vec2(BUTTON, HEIGHT), Sense::CLICK);
    let turn = match app.library.is_reading_again() {
        true => {
            ui.ctx().request_repaint_after(STEP);
            (ui.input(|input| input.time) % TURN / TURN) as f32
        }
        false => 0.0,
    };
    marks::finish_button(
        ui,
        rect,
        &response,
        name,
        false,
        |painter, center, color| {
            marks::round_arrow(painter, center, turn, color);
        },
    );
    if response.clicked() && !app.is_dismissing {
        app.read_again();
    }
    response.on_hover_text(name).on_disabled_hover_text(name);
}

fn path(ui: &mut Ui, app: &mut CullerApp, parts: Vec<Root>, room: f32) {
    let (bar, _) = ui.allocate_exact_size(vec2(room, HEIGHT), Sense::hover());
    let font = theme::body();
    let measure = |(index, part): (usize, &Root)| {
        let painter = ui.painter();
        let text = painter.layout_no_wrap(part.name.clone(), font.clone(), theme::TEXT);
        let icon = if index == 0 { ICON } else { 0.0 };
        (text.size().x + icon + 2.0 * PADDING).ceil()
    };
    let widths: Vec<_> = parts.iter().enumerate().map(measure).collect();
    let (hidden, widths) = arrange(&widths, bar.width());

    let mut left = bar.left();
    let mut to_open = None;
    let last = parts.len() - 1;
    for (index, part) in parts.iter().enumerate() {
        if index > 0 && !(hidden.contains(&index) && index > hidden.start) {
            let center = pos2(left + GAP / 2.0, bar.center().y);
            marks::chevron(ui.painter(), center, false, theme::FAINT);
            left += GAP;
        }
        if hidden.contains(&index) {
            if index == hidden.start {
                let rect = Rect::from_min_size(pos2(left, bar.top()), vec2(MORE, HEIGHT));
                left += MORE;
                more(ui, rect, &parts[hidden.clone()], &mut to_open);
            }
            continue;
        }
        let rect = Rect::from_min_size(pos2(left, bar.top()), vec2(widths[index], HEIGHT));
        left += widths[index];
        let response = show_part(ui, app, rect, part, index == 0, index == last);
        if response.clicked() {
            to_open = Some(part.path.clone());
        }
    }
    if let Some(folder) = to_open.filter(|_| !app.is_dismissing) {
        app.go_to(folder);
    }
}

/// Which parts to hide so that the rest fits in `room`, and how wide each part
/// is. The volume and the open folder are always shown, and as many as possible
/// of those before it.
fn arrange(natural: &[f32], room: f32) -> (Range<usize>, Vec<f32>) {
    let last = natural.len() - 1;
    let total = |widths: &[f32], hidden: &Range<usize>| {
        let is_shown = |index: &usize| !hidden.contains(index);
        let shown = (0..widths.len()).filter(is_shown);
        let parts: f32 = shown.clone().map(|index| widths[index]).sum();
        let more = if hidden.is_empty() { 0.0 } else { MORE + GAP };
        parts + more + (shown.count() - 1) as f32 * GAP
    };
    let mut hidden = 1..1;
    let mut widths = natural.to_vec();
    if total(&widths, &hidden) <= room {
        return (hidden, widths);
    }
    for width in &mut widths {
        *width = width.min(LONG);
    }
    while total(&widths, &hidden) > room && hidden.end < last {
        hidden.end += 1;
    }
    let excess = total(&widths, &hidden) - room;
    if excess > 0.0 {
        // Then the open folder gets most of the room, but the volume keeps some.
        let volume = if last > 0 { widths[0] } else { 0.0 };
        let kept = volume.min((room * 0.3).max(volume - excess));
        if last > 0 {
            widths[0] = kept;
        }
        let rest = excess - (volume - kept);
        widths[last] = (widths[last] - rest).max(0.0);
        return (hidden, widths);
    }
    // What is left goes to those that were shortened, the last ones first.
    let mut left = -excess;
    for index in (0..=last).rev().filter(|index| !hidden.contains(index)) {
        let more = (natural[index] - widths[index]).min(left);
        widths[index] += more;
        left -= more;
    }
    (hidden, widths)
}

fn show_part(
    ui: &mut Ui,
    app: &mut CullerApp,
    rect: Rect,
    part: &Root,
    is_volume: bool,
    is_open: bool,
) -> Response {
    let id = ui.scope_id().with(("part", &part.path));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, &part.name));
    let is_active = response.hovered() || response.has_focus();
    if is_active {
        let radius = CornerRadius::same(3);
        ui.painter().rect_filled(rect, radius, theme::SELECTED);
    }
    marks::focus_ring(ui, rect, &response);
    let absence = app.tree.absence(&part.path);
    if app.drag_over(ui, rect, &part.path, absence) == Some(true) {
        drag::mark_target(ui.painter(), rect);
    }
    let mut left = rect.left() + PADDING;
    if is_volume {
        let center = pos2(left + icon::SMALL / 2.0, rect.center().y);
        let is_gone = absence.is_some();
        icon::show(ui, app, &part.path, center, icon::SMALL, is_gone);
        left += ICON;
    }
    let font = theme::body();
    // The width was rounded up, and glyphs may be placed between pixels.
    let room = rect.right() - PADDING - left + 0.5;
    let shown = marks::shorten(ui, &part.name, &font, room);
    let is_short = shown != part.name;
    let color = match (is_active, is_open) {
        (true, _) => Color32::WHITE,
        (false, true) => theme::TEXT,
        (false, false) => theme::WEAK_TEXT,
    };
    let at = pos2(left, rect.center().y);
    ui.painter()
        .text(at, Align2::LEFT_CENTER, shown, font, color);
    Popup::context_menu(&response).show(|ui| folders::copy_path(ui, &part.path));
    match is_short {
        true => response.on_hover_text(&part.name),
        false => response,
    }
}

/// The button for the parts that are not shown, and its menu.
fn more(ui: &mut Ui, rect: Rect, hidden: &[Root], to_open: &mut Option<PathBuf>) {
    let response = ui.interact(rect, ui.scope_id().with("more"), Sense::click());
    let name = "Show the hidden folders";
    marks::finish_button(ui, rect, &response, name, false, marks::dots);
    Popup::menu(&response).show(|ui| {
        ui.set_max_width(360.0);
        for part in hidden {
            let button = ui.add(Button::new(&part.name).truncate());
            if button.clicked() {
                *to_open = Some(part.path.clone());
            }
        }
    });
    response.on_hover_text(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sum of what is shown.
    fn total(hidden: &Range<usize>, widths: &[f32]) -> f32 {
        let shown = (0..widths.len()).filter(|index| !hidden.contains(index));
        let count = shown.clone().count() + usize::from(!hidden.is_empty());
        let more = if hidden.is_empty() { 0.0 } else { MORE };
        shown.map(|index| widths[index]).sum::<f32>() + more + (count - 1) as f32 * GAP
    }

    #[test]
    fn a_path_that_fits_is_left_alone() {
        let widths = [80.0, 60.0, 300.0];
        assert_eq!(arrange(&widths, 464.0), (1..1, widths.to_vec()));
        assert_eq!(arrange(&[80.0], 100.0), (1..1, vec![80.0]));
    }

    #[test]
    fn a_long_path_hides_what_follows_the_volume() {
        let widths = [80.0; 10];
        let (hidden, shown) = arrange(&widths, 500.0);
        assert_eq!((hidden.clone(), &shown[..]), (1..6, &widths[..]));
        assert!(total(&hidden, &shown) <= 500.0);
        assert!(total(&(1..5), &shown) > 500.0, "no more than needed");
    }

    #[test]
    fn very_long_names_are_shortened_and_nothing_leaves_the_bar() {
        // One long name gives way before others are hidden.
        let (hidden, widths) = arrange(&[80.0, 900.0, 80.0], 500.0);
        assert!(hidden.is_empty());
        assert_eq!(widths, [80.0, 500.0 - 160.0 - 2.0 * GAP, 80.0]);
        for natural in [
            &[80.0, 90.0, 900.0][..],
            &[900.0, 90.0, 900.0],
            &[900.0],
            &[80.0, 90.0, 90.0, 1200.0, 1200.0],
        ] {
            for room in [120.0, 300.0, 860.0] {
                let (hidden, widths) = arrange(natural, room);
                let total = total(&hidden, &widths);
                assert!(total <= room + 0.01, "{natural:?} in {room}: {total}");
                assert!(widths[natural.len() - 1] > 20.0);
                assert!(!hidden.contains(&0) && !hidden.contains(&(natural.len() - 1)));
            }
        }
    }
}
