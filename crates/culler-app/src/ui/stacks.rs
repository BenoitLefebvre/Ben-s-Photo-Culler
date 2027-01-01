//! How stacks look in the grid, and their controls at the top.

use culler_core::PhotoId;
use eframe::egui::{
    Align2, Button, Color32, Context, CornerRadius, CursorIcon, Id, Painter, PointerButton, Popup,
    Pos2, Rect, Role, Sense, Slider, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, vec2,
};

use super::{marks, status};
use crate::app::{CullerApp, InStack};
use crate::settings::STACK_GAPS;
use crate::theme;

/// Behind the photos of an open stack.
const BAND: Color32 = Color32::from_gray(0x2f);
const EDGE: Color32 = Color32::from_gray(0x5a);
const NUMBER: f32 = 18.0;
/// Between the icon and the number.
const AFTER_ICON: f32 = 4.0;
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
    for number in (1..=(stack.count - 1).min(2)).rev() {
        let offset = Vec2::splat(STEP) * number as f32;
        let sheet = image.translate(vec2(offset.x, -offset.y));
        painter.rect(
            sheet,
            CornerRadius::ZERO,
            theme::HOVERED,
            stroke,
            StrokeKind::Inside,
        );
    }
}

/// The number of photos, over the upper right corner of `area`. The icon of a stack is
/// before it if both fit into `room`, if any. Returns whether it was clicked.
pub fn number(
    ui: &Ui,
    id: PhotoId,
    name: &str,
    area: Rect,
    stack: Option<InStack>,
    room: Option<f32>,
) -> bool {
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
    let mut size = vec2((text.size().x + 12.0).max(24.0), NUMBER);
    let with_icon = size.x + SMALL_ICON.x + AFTER_ICON;
    let has_icon = room.is_some_and(|room| with_icon <= room);
    if has_icon {
        size.x = with_icon;
    }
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
    let mut rest = place;
    if has_icon {
        let center = place.left_center() + vec2(6.0 + SMALL_ICON.x / 2.0, 0.0);
        small_icon(painter, center, color);
        rest.min.x += SMALL_ICON.x + AFTER_ICON;
    }
    let at = Align2::CENTER_CENTER.anchor_size(rest.center(), text.size());
    painter.galley(at.min, text, color);
    let is_clicked = response.clicked() && !response.double_clicked() && !response.triple_clicked();
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.on_hover_text(tip);
    is_clicked
}

/// A narrower window than this has room for one button only, beside the filters.
const ROOM_FOR_TWO: f32 = 1000.0;

pub fn has_two(ctx: &Context) -> bool {
    ctx.content_rect().width() >= ROOM_FOR_TWO
}

/// What `controls` takes of the toolbar, with the space around it.
pub fn room(ctx: &Context) -> f32 {
    if has_two(ctx) { 58.0 } else { 32.0 }
}

/// The button for all stacks, and the one for what else there is. In a narrow
/// window that is one, whose menu has both. From right to left, as this is at the
/// right end of the bar. Only the width of the window decides how wide it is, or
/// the filters would move.
pub fn controls(ui: &mut Ui, app: &mut CullerApp) {
    let has_two = has_two(ui.ctx());
    let name = "Options for stacks";
    let more = match has_two {
        true => marks::button(ui, vec2(16.0, 22.0), name, false, |painter, at, color| {
            marks::chevron(painter, at, true, color);
        }),
        false => marks::button(ui, vec2(22.0, 22.0), name, false, draw),
    };
    // After a click, a key is for the photos again.
    if more.clicked_by(PointerButton::Primary) {
        more.surrender_focus();
    }
    let close = eframe::egui::PopupCloseBehavior::CloseOnClickOutside;
    Popup::menu(&more).close_behavior(close).show(|ui| {
        ui.set_width(250.0);
        if !has_two {
            let all = All::of(app);
            let button = ui.add_enabled(all.can_change, Button::new(all.name()));
            if button.clicked() {
                app.open_all_stacks(all.has_closed);
            }
            button.on_disabled_hover_text(why_none(app));
            ui.separator();
        }
        options(ui, app);
    });
    if !has_two {
        return;
    }
    let all = All::of(app);
    ui.add_enabled_ui(all.can_change, |ui| {
        let is_open = all.has_any && !all.has_closed;
        let button = marks::button(ui, vec2(26.0, 22.0), all.name(), is_open, draw);
        if button.clicked() {
            button.surrender_focus();
            // Else the click was to close a menu.
            if !app.is_dismissing {
                app.open_all_stacks(all.has_closed);
            }
        }
        button.on_disabled_hover_text(why_none(app));
    });
}

/// What the button for all stacks does.
struct All {
    has_any: bool,
    has_closed: bool,
    can_change: bool,
}

impl All {
    fn of(app: &CullerApp) -> Self {
        let has_any = app.stacks.stack_count() > 0;
        Self {
            has_any,
            has_closed: app.stacks.has_closed(),
            // Else most of what is compared would be gone. In the filmstrip, nothing
            // would change.
            can_change: has_any && !app.is_comparing() && !app.is_strip(),
        }
    }

    fn name(&self) -> &'static str {
        match (self.has_any, self.has_closed) {
            (true, false) => "Close all stacks",
            _ => "Open all stacks",
        }
    }
}

fn why_none(app: &CullerApp) -> &'static str {
    if app.is_comparing() {
        "Go to the gallery to open or close stacks"
    } else if app.is_strip() && app.stacks.stack_count() > 0 {
        "The filmstrip shows all photos of every stack"
    } else if !app.settings.stacks {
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
    draw_scaled(painter, center, 1.0, color);
}

/// How much of the button's size the icon has beside text, where it is about as
/// high as the digits.
const SMALL: f32 = 0.8;
/// What `small_icon` takes.
pub const SMALL_ICON: Vec2 = vec2(17.6 * SMALL, 14.6 * SMALL);

/// The same icon beside text, with its middle at `center`.
pub fn small_icon(painter: &Painter, center: Pos2, color: Color32) {
    // The sheets behind look out further than the front one.
    let center = center - vec2(0.8, -0.8) * SMALL;
    draw_scaled(painter, center, SMALL, color);
}

fn draw_scaled(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let radius = CornerRadius::same(1);
    let front = Rect::from_center_size(center + vec2(-2.0, 2.0) * scale, vec2(12.0, 9.0) * scale);
    painter.rect_stroke(front, radius, stroke, StrokeKind::Middle);
    for step in [1.0, 2.0] {
        let at = front.translate(vec2(2.8, -2.8) * step * scale);
        painter.hline(at.left()..=at.right(), at.top(), stroke);
        painter.vline(at.right(), at.top()..=at.bottom(), stroke);
    }
}
