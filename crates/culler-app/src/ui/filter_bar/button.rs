//! The filter button in the toolbar, and beside it what the filter is set to.

use culler_core::{Filter, Section};
use eframe::egui::{
    Align2, Color32, Context, FontId, Label, Painter, Pos2, Rect, Response, RichText, Role, Sense,
    Shape, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::super::{marks, stacks, status, view};
use super::{choices, is_clicked, names};
use crate::app::{CullerApp, Mode};
use crate::theme;

const TITLE: &str = "More filters";
const CLEAR: f32 = 22.0;
/// Less room than this is not worth a text.
const SHORTEST: f32 = 60.0;

/// Room for the right end of the toolbar, until it is known.
fn right_end(ctx: &Context) -> f32 {
    let others = if stacks::has_two(ctx) { 230.0 } else { 208.0 };
    others + stacks::room(ctx) + view::room(ctx)
}

/// The ratings and labels, the button that shows and hides the section, and while
/// anything is checked, one to clear it.
pub fn button(ui: &mut Ui, app: &mut CullerApp) {
    let start = ui.cursor().min;
    let is_grid = app.mode == Mode::Grid;
    let right = app.filter_choices.right;
    let right = right.unwrap_or_else(|| right_end(ui.ctx()));
    let end = ui.ctx().content_rect().right() - right;
    // In the loupe, a star is always the rating of the photo.
    if is_grid {
        let after = size_of(ui, 2).x + CLEAR + 3.0 * ui.spacing().item_spacing.x;
        choices::show(ui, app, end - start.x - after);
    }
    let checks = in_section(&app.filter).count();
    let is_shown = app.shows_more_filters();
    let button = ui.add_enabled_ui(is_grid, |ui| filter_button(ui, is_shown, checks));
    if is_clicked(app, &button.inner) {
        app.toggle_more_filters();
    }
    // “All keywords” is a check too, though it hides nothing by itself.
    if app.filter != Filter::default() {
        let room = end - ui.cursor().left();
        if is_clicked(app, &clear_button(ui, room)) {
            app.filter = Filter::default();
        }
    }
    app.filter_choices.area = Some(Rect::from_min_max(start, ui.min_rect().max));
}

/// A cross in a circle, since a plain one stands for rejected photos. With its
/// word where there is room.
fn clear_button(ui: &mut Ui, room: f32) -> Response {
    const WORD: &str = "Clear";
    let word = ui
        .painter()
        .layout_no_wrap(WORD.to_owned(), theme::body(), theme::TEXT);
    let width = CLEAR + word.size().x + 5.0;
    let has_word = width <= room;
    let size = vec2(if has_word { width } else { CLEAR }, 22.0);
    let name = "Clear all filters";
    marks::button(ui, size, name, false, |painter, center, color| {
        let left = center.x - size.x / 2.0;
        let mark = pos2(left + CLEAR / 2.0, center.y);
        painter.circle_stroke(mark, 7.0, Stroke::new(1.2, color));
        marks::cross(painter, mark, 2.8, Stroke::new(1.3, color));
        if has_word {
            let at = pos2(left + CLEAR, center.y);
            painter.text(at, Align2::LEFT_CENTER, WORD, theme::body(), color);
        }
    })
}

/// The checks of the section, without those in the toolbar.
fn in_section(filter: &Filter) -> Filter {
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

/// The filter button with room for `digits` of checks.
fn size_of(ui: &Ui, digits: usize) -> Vec2 {
    let painter = ui.painter();
    let width = |text: String, font| painter.layout_no_wrap(text, font, theme::TEXT).size().x;
    let badge = match digits {
        0 => 0.0,
        _ => badge(width("0".repeat(digits), theme::small())) + 6.0,
    };
    vec2(
        26.0 + width(TITLE.to_owned(), theme::body()) + badge + 9.0,
        22.0,
    )
}

fn badge(number: f32) -> f32 {
    (number + 9.0).max(16.0)
}

fn filter_button(ui: &mut Ui, is_shown: bool, checks: usize) -> Response {
    let color = match (checks > 0, ui.is_enabled()) {
        (true, _) => theme::ACCENT,
        (false, true) => theme::TEXT,
        (false, false) => theme::FAINT,
    };
    let painter = ui.painter();
    let text = painter.layout_no_wrap(TITLE.to_owned(), theme::body(), color);
    let number = (checks > 0).then(|| {
        let font = FontId::proportional(theme::SMALL);
        painter.layout_no_wrap(status::count(checks), font, theme::LINE)
    });
    let badge = number.as_ref().map_or(0.0, |number| badge(number.size().x));
    let digits = number.as_ref().map_or(0, |_| status::count(checks).len());
    let size = size_of(ui, digits);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = match checks {
            0 => TITLE.to_owned(),
            _ => format!("{TITLE}, {} checked", status::count(checks)),
        };
        WidgetInfo::selected(Role::Button, ui.is_enabled(), is_shown, name)
    });
    let visuals = ui.style().interact_selectable(&response, is_shown);
    let painter = ui.painter();
    painter.rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    let middle = rect.center().y;
    funnel(painter, pos2(rect.left() + 15.0, middle), checks > 0, color);
    let left = rect.left() + 26.0;
    let end = left + text.size().x;
    painter.galley(pos2(left, middle - text.size().y / 2.0), text, color);
    if let Some(number) = number {
        let place = pos2(end + 6.0 + badge / 2.0, middle);
        let plate = Rect::from_center_size(place, vec2(badge, 16.0));
        painter.rect_filled(plate, 8.0, color);
        let at = Align2::CENTER_CENTER.anchor_size(place, number.size());
        painter.galley(at.min, number, theme::LINE);
    }
    marks::focus_ring(ui, rect, &response);
    let tip = match (is_shown, checks > 0) {
        (true, _) => "Hide these filters. What is checked stays checked.",
        (false, true) => "What is checked here may hide photos. Click to change it.",
        (false, false) => "Filter by camera, lens, keywords and more",
    };
    response
        .on_hover_text(tip)
        .on_disabled_hover_text("These filters are shown with the thumbnails")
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
