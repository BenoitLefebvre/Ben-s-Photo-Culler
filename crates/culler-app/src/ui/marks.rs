//! Small drawings: stars, marks and the pictures on buttons. They are shapes
//! and not characters, which a font may lack.

use std::f32::consts::TAU;

use culler_xmp::Label;
use eframe::egui::{
    self, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::theme;

/// The corners of a star of outer radius `radius`.
fn star_points(center: Pos2, radius: f32) -> Vec<Pos2> {
    (0..10)
        .map(|i| {
            let length = if i % 2 == 0 { radius } else { radius * 0.42 };
            let angle = i as f32 / 10.0 * TAU - TAU / 4.0;
            center + length * Vec2::angled(angle)
        })
        .collect()
}

pub fn star(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let points = star_points(center + vec2(0.0, radius * 0.06), radius);
    fan(painter, center, &points, color);
}

pub fn empty_star(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let points = star_points(center + vec2(0.0, radius * 0.06), radius * 0.9);
    painter.add(Shape::closed_line(points, Stroke::new(1.0, color)));
}

/// Fills a shape all of whose corners can be seen from `center`. egui fills
/// only convex shapes.
fn fan(painter: &Painter, center: Pos2, points: &[Pos2], color: Color32) {
    let soft = 0.5 / painter.pixels_per_point();
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for &point in points {
        let outward = (point - center).normalized() * soft;
        mesh.colored_vertex(point - outward, color);
        mesh.colored_vertex(point + outward, Color32::TRANSPARENT);
    }
    let count = points.len() as u32;
    for i in 0..count {
        let (a, b) = (1 + 2 * i, 1 + 2 * ((i + 1) % count));
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    painter.add(mesh);
}

/// The mark of a rejected photo.
pub fn cross(painter: &Painter, center: Pos2, radius: f32, stroke: Stroke) {
    for direction in [vec2(1.0, 1.0), vec2(1.0, -1.0)] {
        let half = direction * radius * 0.7;
        painter.line_segment([center - half, center + half], stroke);
    }
}

/// Over the icon of a folder that is not there. The dark edge sets it off from
/// the icon and from any row.
pub fn missing(painter: &Painter, center: Pos2, side: f32) {
    let radius = side * 0.42;
    cross(painter, center, radius + 1.0, Stroke::new(3.5, theme::LINE));
    cross(painter, center, radius, Stroke::new(2.0, theme::MISSING));
}

/// A plug beside its socket, 14 points wide: a drive that is not connected.
pub fn unplugged(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let line = |from: Vec2, to: Vec2| {
        painter.line_segment([center + from, center + to], stroke);
    };
    let block = |left: f32| {
        let corner = center + vec2(left, -3.5);
        let block = Rect::from_min_size(corner, vec2(3.0, 7.0));
        painter.rect_filled(block, CornerRadius::same(1), color);
    };
    line(vec2(-7.0, 0.0), vec2(-4.0, 0.0));
    block(-4.5);
    for y in [-2.0, 2.0] {
        line(vec2(-1.5, y), vec2(0.5, y));
    }
    block(2.0);
    line(vec2(5.0, 0.0), vec2(7.0, 0.0));
}

/// A triangle with an exclamation mark, about `2 * radius` wide.
pub fn warning(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let corners = [
        center + vec2(0.0, -radius),
        center + vec2(radius, radius * 0.8),
        center + vec2(-radius, radius * 0.8),
    ];
    painter.add(Shape::convex_polygon(corners.into(), color, Stroke::NONE));
    let dark = Color32::from_gray(0x1a);
    let width = (radius * 0.28).max(1.2);
    painter.line_segment(
        [
            center + vec2(0.0, -radius * 0.35),
            center + vec2(0.0, radius * 0.25),
        ],
        Stroke::new(width, dark),
    );
    painter.circle_filled(center + vec2(0.0, radius * 0.52), width * 0.55, dark);
}

/// Two sheets, for a RAW file with its JPEG.
pub fn pair(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let size = vec2(radius * 1.35, radius * 1.1);
    let back = Rect::from_center_size(center + vec2(0.3, -0.3) * radius, size);
    let front = Rect::from_center_size(center + vec2(-0.3, 0.35) * radius, size);
    let stroke = Stroke::new(1.1, color);
    // The part of the back sheet that the front one does not cover.
    painter.add(Shape::line(
        vec![
            pos2(back.left(), front.top() - 1.0),
            back.left_top(),
            back.right_top(),
            back.right_bottom(),
            pos2(front.right() + 1.0, back.bottom()),
        ],
        stroke,
    ));
    painter.rect_filled(front, CornerRadius::same(1), color);
}

/// Two sliders, for an edited photo. If the edits are only partly shown, the
/// lower one is broken off.
pub fn edited(painter: &Painter, center: Pos2, radius: f32, color: Color32, is_partial: bool) {
    let stroke = Stroke::new(1.2, color);
    for (y, knob) in [(-0.45, 0.35), (0.45, -0.35)] {
        let y = center.y + y * radius;
        let is_broken = is_partial && y > center.y;
        let end = if is_broken { 0.1 } else { 1.0 };
        painter.hline(center.x - radius..=center.x + end * radius, y, stroke);
        if is_broken {
            painter.circle_filled(pos2(center.x + 0.75 * radius, y), 1.0, color);
        }
        painter.circle_filled(pos2(center.x + knob * radius, y), radius * 0.36, color);
    }
}

pub fn label(painter: &Painter, rect: Rect, label: &Label) {
    painter.rect_filled(rect, CornerRadius::same(2), theme::label_color(label));
}

/// Four corners that point outward, or inward while full screen is on.
pub fn full_screen(painter: &Painter, center: Pos2, is_on: bool, stroke: Stroke) {
    let (corner, end) = if is_on { (2.0, 6.0) } else { (6.0, 2.0) };
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let at = |far: f32, down: f32| center + vec2(x * far, y * down * 0.85);
        let line = vec![at(end, corner), at(corner, corner), at(corner, end)];
        painter.add(Shape::line(line, stroke));
    }
}

/// The corners of a frame around a point.
pub fn focus_frame(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let at = |far: f32, down: f32| center + vec2(x * far, y * down);
        painter.line(vec![at(3.0, 5.5), at(6.5, 5.5), at(6.5, 2.5)], stroke);
    }
    painter.circle_filled(center, 1.6, color);
}

/// A box that something leaves.
pub fn hand_over(painter: &Painter, center: Pos2, stroke: Stroke) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let side = [
        (-0.5, -4.5),
        (-5.5, -4.5),
        (-5.5, 6.0),
        (5.0, 6.0),
        (5.0, 1.0),
    ];
    painter.line(side.map(|(x, y)| at(x, y)).to_vec(), stroke);
    painter.line_segment([at(-1.0, 1.5), at(6.0, -5.5)], stroke);
    painter.line(vec![at(2.0, -5.5), at(6.0, -5.5), at(6.0, -1.5)], stroke);
}

/// Most of a circle with a point at its end, after this part of a turn.
pub fn round_arrow(painter: &Painter, center: Pos2, turn: f32, color: Color32) {
    const RADIUS: f32 = 5.0;
    const POINTS: u8 = 24;
    let start = (turn - 0.1) * TAU;
    let sweep = 0.78 * TAU;
    let at = |angle: f32, radius: f32| center + radius * Vec2::angled(angle);
    let points = (0..=POINTS).map(|n| at(start + sweep * f32::from(n) / f32::from(POINTS), RADIUS));
    painter.add(Shape::line(points.collect(), Stroke::new(1.5, color)));
    let end = start + sweep;
    let tip = at(end, RADIUS) + 3.6 * Vec2::angled(end + TAU / 4.0);
    let head = vec![at(end, RADIUS - 3.0), tip, at(end, RADIUS + 3.0)];
    painter.add(Shape::convex_polygon(head, color, Stroke::NONE));
}

/// Points to the right, or down if open.
pub fn chevron(painter: &Painter, center: Pos2, is_open: bool, color: Color32) {
    let (a, b, c) = if is_open {
        (vec2(-3.5, -1.8), vec2(0.0, 1.8), vec2(3.5, -1.8))
    } else {
        (vec2(-1.8, -3.5), vec2(1.8, 0.0), vec2(-1.8, 3.5))
    };
    let points = [a, b, c].map(|offset| center + offset);
    painter.add(Shape::line(points.into(), Stroke::new(1.4, color)));
}

/// An arrow up or down, for the direction of a sort.
pub fn arrow(painter: &Painter, center: Pos2, is_down: bool, color: Color32) {
    let sign = if is_down { 1.0 } else { -1.0 };
    let stroke = Stroke::new(1.4, color);
    let tip = center + vec2(0.0, 4.5 * sign);
    painter.line_segment([center - vec2(0.0, 4.5 * sign), tip], stroke);
    let head = [vec2(-3.2, -3.2), Vec2::ZERO, vec2(3.2, -3.2)];
    let head = head.map(|v| tip + vec2(v.x, v.y * sign));
    painter.add(Shape::line(head.into(), stroke));
}

/// A folder, as wide as `area`.
pub fn folder(painter: &Painter, area: Rect, color: Color32) {
    let at = |x: f32, y: f32| area.min + vec2(x, y) * area.size();
    let radius = CornerRadius::same((area.width() * 0.06).round().max(1.0) as u8);
    let back = Rect::from_min_max(at(0.06, 0.17), at(0.46, 0.4));
    let front = Rect::from_min_max(at(0.06, 0.27), at(0.94, 0.83));
    painter.rect_filled(back, radius, color);
    painter.rect_filled(front, radius, color);
}

/// An arrow that turns up, for the button to the parent folder.
pub fn up(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let at = |x: f32, y: f32| center + vec2(x, y);
    let line = vec![at(5.0, 4.5), at(-2.0, 4.5), at(-2.0, -4.5)];
    painter.add(Shape::line(line, stroke));
    let head = vec![at(-5.2, -1.3), at(-2.0, -4.5), at(1.2, -1.3)];
    painter.add(Shape::line(head, stroke));
}

/// Three dots, for what is not shown.
pub fn dots(painter: &Painter, center: Pos2, color: Color32) {
    for x in [-5.0, 0.0, 5.0] {
        painter.circle_filled(center + vec2(x, 0.0), 1.4, color);
    }
}

/// A window with one side filled, for the buttons that hide a panel.
pub fn side_panel(painter: &Painter, center: Pos2, is_left: bool, is_shown: bool, color: Color32) {
    let window = Rect::from_center_size(center, vec2(15.0, 11.0));
    let x = if is_left {
        window.left() + 5.0
    } else {
        window.right() - 5.0
    };
    let mut side = window;
    if is_left {
        side.max.x = x;
    } else {
        side.min.x = x;
    }
    if is_shown {
        painter.rect_filled(side, CornerRadius::same(1), color);
    }
    let stroke = Stroke::new(1.0, color);
    painter.rect_stroke(window, CornerRadius::same(2), stroke, StrokeKind::Middle);
    painter.vline(x, window.y_range(), stroke);
}

pub fn pin(painter: &Painter, center: Pos2, is_set: bool, color: Color32) {
    if is_set {
        star(painter, center, 6.0, color);
    } else {
        empty_star(painter, center, 6.0, color);
    }
}

/// A button that is a drawing. `name` says what it does, for the tooltip and
/// for assistive technology.
pub fn button(
    ui: &mut Ui,
    size: Vec2,
    name: &str,
    is_selected: bool,
    draw: impl FnOnce(&Painter, Pos2, Color32),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    finish_button(ui, rect, &response, name, is_selected, draw);
    response.on_hover_text(name)
}

pub fn finish_button(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    name: &str,
    is_selected: bool,
    draw: impl FnOnce(&Painter, Pos2, Color32),
) {
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), is_selected, name));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let is_active = response.hovered() || response.has_focus();
    if is_selected || is_active {
        let fill = ui.style().interact_selectable(response, is_selected);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(3), fill.weak_bg_fill);
    }
    focus_ring(ui, rect, response);
    let color = match (is_active || is_selected, ui.is_enabled()) {
        (_, false) => theme::FAINT,
        (true, true) => Color32::WHITE,
        (false, true) => theme::WEAK_TEXT,
    };
    draw(ui.painter(), rect.center(), color);
}

/// Shows which control the keyboard acts on.
pub fn focus_ring(ui: &Ui, rect: Rect, response: &Response) {
    if response.has_focus() {
        let stroke = Stroke::new(1.5, theme::ACCENT);
        ui.painter()
            .rect_stroke(rect, CornerRadius::same(3), stroke, StrokeKind::Inside);
    }
}

/// Shortens `text` in the middle so that it fits `width`. More is kept of the
/// end, because that is where the frame number is.
pub fn shorten(ui: &Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    ui.fonts_mut(|fonts| shorten_with(text, width, |c| fonts.glyph_width(font, c)))
}

fn shorten_with(text: &str, width: f32, mut measure: impl FnMut(char) -> f32) -> String {
    let widths: Vec<(char, f32)> = text.chars().map(|c| (c, measure(c))).collect();
    if widths.iter().map(|(_, width)| width).sum::<f32>() <= width {
        return text.to_owned();
    }
    let room = (width - measure('…')).max(0.0);
    let mut used = 0.0;
    let mut fits = |limit: f32, letter: f32| {
        let is_fitting = used + letter <= limit;
        if is_fitting {
            used += letter;
        }
        is_fitting
    };
    let end = widths
        .iter()
        .rev()
        .take_while(|(_, letter)| fits(room * 0.72, *letter))
        .count();
    let start = widths
        .iter()
        .take_while(|(_, letter)| fits(room, *letter))
        .count();
    let letters = |range: &[(char, f32)]| range.iter().map(|(c, _)| *c).collect::<String>();
    let after = &widths[widths.len() - end..];
    format!("{}…{}", letters(&widths[..start]), letters(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_keep_their_frame_number() {
        let short = |name: &str, width| shorten_with(name, width, |_| 1.0);
        assert_eq!(short("IMG_1.CR3", 9.0), "IMG_1.CR3");
        let name = "20260102_120000-0000_IMG_0042.CR3";
        assert_eq!(short(name, 18.0), "20260…IMG_0042.CR3");
        assert_eq!(short(name, 0.0), "…");
        assert_eq!(short("Été_à_la_mer_0042.jpg", 12.0), "Été_…042.jpg");
    }
}
