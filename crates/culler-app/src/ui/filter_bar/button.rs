//! The ratings and labels in the toolbar, and beside them what the filter is set to.

use culler_core::{Filter, Section};
use eframe::egui::{
    Align2, Context, Label, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2,
};

use super::super::{marks, stacks, status, view};
use super::{Badge, choices, is_clicked, names};
use crate::app::{CullerApp, Mode};
use crate::theme;

/// The circle with the cross.
const CLEAR: f32 = 22.0;
/// The whole button with two digits of checks, which is room enough.
const CLEAR_ALL: f32 = 90.0;
/// Less room than this is not worth a text.
const SHORTEST: f32 = 60.0;

/// Room for the right end of the toolbar, until it is known.
fn right_end(ctx: &Context) -> f32 {
    let others = if stacks::has_two(ctx) { 230.0 } else { 208.0 };
    others + stacks::room(ctx) + view::room(ctx)
}

/// The ratings and labels, and while anything is checked, a button to clear it.
pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let start = ui.cursor().min;
    let is_grid = app.mode == Mode::Grid;
    let right = app.filter_choices.right;
    let right = right.unwrap_or_else(|| right_end(ui.ctx()));
    let end = ui.ctx().content_rect().right() - right;
    // In the loupe, a star is always the rating of the photo.
    if is_grid {
        let after = CLEAR_ALL + 2.0 * ui.spacing().item_spacing.x;
        choices::show(ui, app, end - start.x - after);
    }
    // “All keywords” is a check too, though it hides nothing by itself.
    if app.filter != Filter::default() {
        let room = end - ui.cursor().left();
        let (checks, tip) = match is_grid {
            true => {
                let checks = in_section(&app.filter).count();
                (
                    checks,
                    format!("{} checked in “More filters”", status::count(checks)),
                )
            }
            // The stars and labels are not in view there either.
            false => {
                let checks = app.filter.count();
                (checks, format!("{} checked", status::count(checks)))
            }
        };
        if is_clicked(app, &clear_button(ui, room, checks, tip)) {
            app.filter = Filter::default();
        }
    }
    app.filter_choices.area = Some(Rect::from_min_max(start, ui.min_rect().max));
}

/// A cross in a circle, since a plain one stands for rejected photos. With its
/// word where there is room, and the number of checks that the toolbar does not
/// show. `tip` says what that is.
fn clear_button(ui: &mut Ui, room: f32, checks: usize, tip: String) -> Response {
    const WORD: &str = "Clear";
    let word = ui
        .painter()
        .layout_no_wrap(WORD.to_owned(), theme::body(), theme::TEXT);
    let word = word.size().x + 5.0;
    let badge = Badge::new(ui.painter(), checks);
    let number = badge.as_ref().map_or(0.0, |badge| badge.size.x + 4.0);
    let has_word = CLEAR + word + number <= room;
    let word = if has_word { word } else { 0.0 };
    let size = vec2(CLEAR + word + number, 22.0);
    let name = "Clear all filters";
    let (rect, button) = ui.allocate_exact_size(size, Sense::click());
    marks::finish_button(ui, rect, &button, name, false, |painter, center, color| {
        let left = center.x - size.x / 2.0;
        let mark = pos2(left + CLEAR / 2.0, center.y);
        painter.circle_stroke(mark, 7.0, Stroke::new(1.2, color));
        marks::cross(painter, mark, 2.8, Stroke::new(1.3, color));
        if has_word {
            let at = pos2(left + CLEAR, center.y);
            painter.text(at, Align2::LEFT_CENTER, WORD, theme::body(), color);
        }
        if let Some(badge) = badge {
            let right = center.x + size.x / 2.0 - 4.0;
            let at = pos2(right - badge.size.x / 2.0, center.y);
            badge.show(painter, at);
        }
    });
    if checks == 0 {
        return button.on_hover_text(name);
    }
    let button = button.on_hover_text(format!("{name}. {tip}."));
    ui.ctx()
        .accesskit_node_builder(button.id, |node| node.set_description(tip));
    button
}

/// The checks of the section, without those in the toolbar.
pub(super) fn in_section(filter: &Filter) -> Filter {
    let mut filter = filter.clone();
    filter.clear(Section::Ratings);
    filter.clear(Section::Labels);
    filter
}

/// Names what is checked but not in view, as far as there is room.
pub fn active(ui: &mut Ui, app: &mut CullerApp) {
    app.filter_choices.right = Some(ui.ctx().content_rect().right() - ui.max_rect().right());
    let filter = match app.mode {
        Mode::Grid => in_section(&app.filter),
        Mode::Loupe | Mode::Compare => app.filter.clone(),
    };
    if filter.is_on() && !app.shows_more_filters() && ui.available_width() >= SHORTEST {
        let mut text = names::summary(&filter);
        let left = app.left_to_measure();
        if left > 0 {
            text += &format!(", {} left to measure", status::count(left));
        }
        let text = RichText::new(text).color(theme::TEXT);
        // It shows all of the text under the pointer if that was cut off.
        ui.add(Label::new(text).truncate());
    }
}
