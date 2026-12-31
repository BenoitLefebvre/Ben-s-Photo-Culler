//! How stacks look in the grid, and their controls at the top.

use culler_core::PhotoId;
use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, Painter, PointerButton, Popup, Pos2, Rect, Role,
    Sense, Slider, Stroke, StrokeKind, Ui, WidgetInfo, vec2,
};

use super::{marks, status};
use crate::app::{CullerApp, InStack};
use crate::settings::STACK_GAPS;
use crate::theme;

/// Behind the photos of an open stack.
const BAND: Color32 = Color32::from_gray(0x2f);
const EDGE: Color32 = Color32::from_gray(0x5a);
const NUMBER: f32 = 18.0;
/// How far each photo behind a closed stack looks out.
const STEP: f32 = 2.5;

/// What the cell of a photo says besides, for assistive technology.
pub fn describe(stack: Option<InStack>) -> String {
    match stack {
        None => String::new(),
        Some(stack) if stack.is_open => {
            let (number, count) = (stack.number, stack.count);
            format!(", photo {number} of {count} in an open stack")
        }
        Some(stack) => format!(", closed stack of {} photos", stack.count),
    }
}

/// Joins the photos of an open stack. Below the plate of a selected one.
pub fn paint_band(painter: &Painter, rect: Rect, gap: f32, stack: Option<InStack>) {
    let Some(stack) = stack.filter(|stack| stack.is_open) else {
        return;
    };
    // Round at the ends of the stack only, and on from one photo to the next.
    let end = |is_end| if is_end { 4 } else { 0 };
    let (first, last) = (end(stack.number == 1), end(stack.number == stack.count));
    let radius = CornerRadius {
        nw: first,
        sw: first,
        ne: last,
        se: last,
    };
    let mut band = rect;
    if stack.number < stack.count {
        band.max.x += gap;
    }
    painter.rect_filled(band, radius, BAND);
    // Seen below selected photos too.
    let line = Stroke::new(2.0, theme::GONE);
    painter.hline(band.x_range(), rect.bottom() + gap / 2.0, line);
}

/// The photos behind the one that a closed stack shows, which is at `image`.
pub fn paint_behind(painter: &Painter, image: Rect, stack: Option<InStack>) {
    let Some(stack) = stack.filter(|stack| !stack.is_open) else {
        return;
    };
    let stroke = Stroke::new(1.0, EDGE);
    for step in (1..=(stack.count - 1).min(2)).rev() {
        let offset = STEP * step as f32;
        let sheet = image.translate(vec2(offset, -offset));
        painter.rect(
            sheet,
            CornerRadius::ZERO,
            theme::HOVERED,
            stroke,
            StrokeKind::Inside,
        );
    }
}

/// The number of photos, over the upper right corner of `area`. Returns whether
/// it was clicked.
pub fn number(ui: &Ui, id: PhotoId, name: &str, area: Rect, stack: Option<InStack>) -> bool {
    let Some(stack) = stack else {
        return false;
    };
    let count = status::count(stack.count);
    let (text, tip) = match stack.is_open {
        true => (
            format!("{}/{count}", stack.number),
            format!(
                "Close this stack of {count} photos (G). \
                 Shift+X keeps the selected ones and rejects the rest."
            ),
        ),
        false => (
            count.clone(),
            format!(
                "Open this stack of {count} photos (G). While it is closed, \
                 ratings and labels change only the photo shown."
            ),
        ),
    };
    let painter = ui.painter();
    let color = Color32::WHITE;
    let text = painter.layout_no_wrap(text, theme::small(), color);
    let size = vec2((text.size().x + 12.0).max(24.0), NUMBER);
    let place = Rect::from_min_size(area.right_top() + vec2(-size.x - 2.0, 2.0), size);
    // The number itself is part of it, so that a press is for nothing else once
    // the stack has changed.
    let id = Id::unique(("stack", stack.id, id, stack.is_open));
    let response = ui.interact(place.expand(2.0), id, Sense::CLICK);
    response.widget_info(|| {
        let verb = if stack.is_open { "Close" } else { "Open" };
        let text = format!("{verb} the stack of {count} at “{name}”");
        WidgetInfo::labeled(Role::Button, true, text)
    });
    let (fill, line) = match response.hovered() {
        true => (Color32::from_gray(0x50), Color32::WHITE),
        false => (Color32::from_black_alpha(0xd0), Color32::from_gray(0x70)),
    };
    let radius = CornerRadius::same(4);
    let stroke = Stroke::new(1.0, line);
    painter.rect(place, radius, fill, stroke, StrokeKind::Inside);
    let at = Align2::CENTER_CENTER.anchor_size(place.center(), text.size());
    painter.galley(at.min, text, color);
    let is_clicked = response.clicked() && !response.double_clicked() && !response.triple_clicked();
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.on_hover_text(tip);
    is_clicked
}

/// The button for all stacks, and the one for what else there is. From right to
/// left, as this is at the right end of the bar.
pub fn controls(ui: &mut Ui, app: &mut CullerApp) {
    let name = "Options for stacks";
    let more = marks::button(ui, vec2(16.0, 22.0), name, false, |painter, at, color| {
        marks::chevron(painter, at, true, color);
    });
    // After a click, a key is for the photos again.
    if more.clicked_by(PointerButton::Primary) {
        more.surrender_focus();
    }
    let close = eframe::egui::PopupCloseBehavior::CloseOnClickOutside;
    Popup::menu(&more).close_behavior(close).show(|ui| {
        ui.set_width(250.0);
        options(ui, app);
    });

    let has_closed = app.stacks.has_closed();
    let has_any = app.stacks.stack_count() > 0;
    let name = match (has_any, has_closed) {
        (true, false) => "Close all stacks",
        _ => "Open all stacks",
    };
    let is_open = has_any && !has_closed;
    ui.add_enabled_ui(has_any, |ui| {
        let size = vec2(26.0, 22.0);
        let button = marks::button(ui, size, name, is_open, draw);
        if button.clicked() {
            button.surrender_focus();
            app.open_all_stacks(has_closed);
        }
        button.on_disabled_hover_text(why_none(app));
    });
}

fn why_none(app: &CullerApp) -> &'static str {
    if !app.settings.stacks {
        "Stacks are turned off"
    } else if app.sort.key != culler_core::SortKey::Captured {
        "Stacks need the order by capture time"
    } else {
        "No photos here were taken in quick succession"
    }
}

fn options(ui: &mut Ui, app: &mut CullerApp) {
    ui.checkbox(&mut app.settings.stacks, "Stack bursts")
        .on_hover_text("Show photos taken in quick succession by one camera as one");
    let name = "Longest pause within a stack";
    ui.label(name);
    let gap = &mut app.settings.stack_gap;
    let slider = Slider::new(gap, STACK_GAPS)
        .step_by(0.1)
        .fixed_decimals(1)
        .suffix(" s");
    let slider = ui.add_enabled(app.settings.stacks, slider);
    slider.widget_info(|| {
        WidgetInfo::slider(app.settings.stacks, f64::from(app.settings.stack_gap), name)
    });
    if app.settings.stacks && app.sort.key != culler_core::SortKey::Captured {
        ui.colored_label(theme::WEAK_TEXT, why_none(app));
    }
}

fn draw(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let radius = CornerRadius::same(1);
    let front = Rect::from_center_size(center + vec2(-2.0, 2.0), vec2(12.0, 9.0));
    painter.rect_stroke(front, radius, stroke, StrokeKind::Middle);
    for step in [1.0, 2.0] {
        let at = front.translate(vec2(2.8 * step, -2.8 * step));
        painter.hline(at.left()..=at.right(), at.top(), stroke);
        painter.vline(at.right(), at.top()..=at.bottom(), stroke);
    }
}
