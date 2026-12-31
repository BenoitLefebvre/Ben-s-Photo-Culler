//! The filter button in the toolbar, and beside it what the filter is set to.

use culler_core::Filter;
use eframe::egui::{
    Align2, Color32, FontId, Label, Painter, Pos2, Rect, Response, RichText, Role, Sense, Shape,
    Stroke, Ui, WidgetInfo, pos2, vec2,
};

use super::super::{marks, status};
use super::{draw_cross, names};
use crate::app::{CullerApp, Mode};
use crate::theme;

/// The button that shows and hides the bar. While that is hidden and a filter is
/// on, there is another one to clear it.
pub fn button(ui: &mut Ui, app: &mut CullerApp) {
    let checks = app.filter.count();
    let is_shown = app.shows_filter_bar();
    let is_grid = app.mode == Mode::Grid;
    let button = ui.add_enabled_ui(is_grid, |ui| filter_button(ui, is_shown, checks));
    if button.inner.clicked() && !app.is_dismissing {
        app.toggle_filter_bar();
    }
    if app.filter.is_on() && !app.shows_filter_bar() {
        let clear = marks::button(ui, vec2(22.0, 22.0), "Clear the filter", false, draw_cross);
        if clear.clicked() && !app.is_dismissing {
            app.filter = Filter::default();
        }
    }
}

/// Names what is checked, as far as there is room. The bar shows it by itself.
pub fn active(ui: &mut Ui, app: &CullerApp) {
    if app.filter.is_on() && !app.shows_filter_bar() {
        let text = RichText::new(names::summary(&app.filter)).color(theme::TEXT);
        // It shows all of the text under the pointer if that was cut off.
        ui.add(Label::new(text).truncate());
    }
}

fn filter_button(ui: &mut Ui, is_shown: bool, checks: usize) -> Response {
    let color = match (checks > 0, ui.is_enabled()) {
        (true, _) => theme::ACCENT,
        (false, true) => theme::TEXT,
        (false, false) => theme::FAINT,
    };
    let painter = ui.painter();
    let text = painter.layout_no_wrap("Filter".to_owned(), theme::body(), color);
    let number = (checks > 0).then(|| {
        let font = FontId::proportional(theme::SMALL);
        painter.layout_no_wrap(status::count(checks), font, theme::LINE)
    });
    let badge = number
        .as_ref()
        .map_or(0.0, |number| (number.size().x + 9.0).max(16.0));
    let after = if checks > 0 { badge + 6.0 } else { 0.0 };
    let size = vec2(26.0 + text.size().x + after + 9.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = match checks {
            0 => "Filter".to_owned(),
            _ => format!("Filter, {} checked", status::count(checks)),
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
        (true, _) => "Hide the filter bar. What is checked stays checked.",
        (false, true) => "Some photos may be hidden. Click to change which are shown.",
        (false, false) => "Choose which photos to show",
    };
    response
        .on_hover_text(tip)
        .on_disabled_hover_text("The filter bar is shown with the thumbnails")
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
