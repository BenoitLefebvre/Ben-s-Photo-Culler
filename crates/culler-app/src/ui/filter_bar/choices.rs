//! The top row of the filter bar: ratings, labels and edits, one click each.

use culler_core::{Section, Value};
use culler_xmp::Label;
use eframe::egui::scroll_area::ScrollBarVisibility;
use eframe::egui::{
    Align2, CornerRadius, Painter, Pos2, Rect, Response, Role, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use super::super::{marks, status::count, status::plural};
use super::{BarState, is_clicked, names::name};
use crate::app::CullerApp;
use crate::theme;

const PADDING: f32 = 6.0;
const PICTURE: f32 = 14.0;
/// Between the picture, the text and the number of photos.
const SPACE: f32 = 4.0;
/// Between ratings, labels and edits.
const APART: f32 = 13.0;
const BUTTON: f32 = 22.0;

/// The same ones are always there, so that each keeps its place: those without
/// photos are gray. Labels of other apps come after the usual ones.
fn choices(state: &BarState) -> [(Section, Vec<Value>); 3] {
    let mut ratings = vec![Value::Missing];
    ratings.extend((1..=5).map(Value::Stars));
    ratings.push(Value::Rejected);
    let mut labels = vec![Value::Missing];
    let usual = [
        Label::Red,
        Label::Yellow,
        Label::Green,
        Label::Blue,
        Label::Purple,
    ];
    labels.extend(usual.map(Value::Label));
    let listed = state.lists.get(&Section::Labels);
    let listed = listed
        .into_iter()
        .flat_map(|list| list.options.values.iter());
    let others = listed.filter(|(value, _)| matches!(value, Value::Label(Label::Other(_))));
    labels.extend(others.map(|(value, _)| value.clone()));
    let edits = vec![Value::Edited, Value::NotEdited];
    [
        (Section::Ratings, ratings),
        (Section::Labels, labels),
        (Section::Edits, edits),
    ]
}

/// What is written beside the picture.
fn text(section: Section, value: &Value) -> String {
    match (section, value) {
        (Section::Ratings, Value::Missing) => "0".to_owned(),
        (_, Value::Stars(stars)) => stars.to_string(),
        (Section::Labels, _) => String::new(),
        _ => name(section, value),
    }
}

fn has_picture(section: Section) -> bool {
    section != Section::Edits
}

pub fn show(ui: &mut Ui, app: &mut CullerApp, state: &mut BarState, row: Rect) {
    let is_held = ui.rect_contains_pointer(row);
    state.follow(Section::Labels, &app.summary, is_held);
    let groups = choices(state);
    let painter = ui.painter().clone();
    let width_of = |text: String, font| {
        let text = painter.layout_no_wrap(text, font, theme::TEXT);
        text.size().x
    };
    // As wide as the largest number there can be, so that nothing moves when
    // the numbers change.
    let most = count(app.library.photos().len());
    let most = "0".repeat(most.len());
    // And apart from the next picture.
    let number = SPACE + width_of(most, theme::small()) + SPACE;
    let width = |section: Section, value: &Value| {
        let text = text(section, value);
        let picture = if has_picture(section) { PICTURE } else { 0.0 };
        let gap = match has_picture(section) && !text.is_empty() {
            true => SPACE,
            false => 0.0,
        };
        2.0 * PADDING + picture + gap + width_of(text, theme::body())
    };
    let each = groups
        .iter()
        .flat_map(|(section, values)| values.iter().map(|value| (*section, value)));
    let buttons = each.clone().count() as f32;
    let plain: f32 = each.map(|(section, value)| width(section, value)).sum();
    let plain = plain + 2.0 * APART;
    let more = match plain + buttons * number <= row.width() {
        true => number,
        false => 0.0,
    };
    // The photos can get another digit, too.
    let more = state.number.filter(|_| is_held).unwrap_or(more);
    state.number = Some(more);
    let has_numbers = more > 0.0;

    let mut child = ui.new_child(UiBuilder::new().max_rect(row));
    let area = ScrollArea::horizontal()
        .id_salt("choices")
        .auto_shrink(false)
        // It would cover the buttons. There is more than fits only with many
        // labels of other apps in a small window.
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
    area.show(&mut child, |ui| {
        let size = vec2(plain + buttons * more, row.height());
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());
        let top = all.center().y - BUTTON / 2.0;
        let mut left = all.left();
        for (index, (section, values)) in groups.iter().enumerate() {
            if index > 0 {
                let stroke = Stroke::new(1.0, theme::SELECTED);
                let line = left + APART / 2.0;
                ui.painter()
                    .vline(line, top + 2.0..=top + BUTTON - 2.0, stroke);
                left += APART;
            }
            for value in values {
                let size = vec2(width(*section, value) + more, BUTTON);
                let rect = Rect::from_min_size(pos2(left, top), size);
                left += size.x;
                let response = choice(ui, app, rect, *section, value, has_numbers);
                if is_clicked(app, &response) {
                    app.filter.toggle(*section, value.clone());
                }
            }
        }
    });
}

fn choice(
    ui: &Ui,
    app: &CullerApp,
    rect: Rect,
    section: Section,
    value: &Value,
    has_number: bool,
) -> Response {
    let options = app.summary.options.get(&section);
    let found = options.and_then(|all| all.values.iter().find(|(other, _)| other == value));
    let photos = found.map_or(0, |(_, photos)| *photos);
    let is_checked = app.filter.is_checked(section, value);
    // What is checked can always be unchecked.
    let is_possible = photos > 0 || is_checked;
    let sense = if is_possible {
        Sense::click()
    } else {
        Sense::hover()
    };
    let id = ui.scope_id().with((section, format!("{value:?}")));
    let response = ui.interact(rect, id, sense);
    let name = name(section, value);
    response.widget_info(|| {
        let text = format!("{name} ({})", count(photos));
        WidgetInfo::selected(Role::CheckBox, is_possible, is_checked, text)
    });
    if response.gained_focus() {
        ui.scroll_to_rect(rect, None);
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let radius = CornerRadius::same(3);
    let plate = rect.shrink2(vec2(1.0, 0.0));
    if is_checked || (is_possible && response.hovered()) {
        painter.rect_filled(plate, radius, theme::SELECTED);
    }
    if is_checked {
        let stroke = Stroke::new(1.0, theme::ACCENT);
        painter.rect_stroke(plate, radius, stroke, StrokeKind::Inside);
    }
    marks::focus_ring(ui, plate, &response);

    let color = if is_possible {
        theme::TEXT
    } else {
        theme::GONE
    };
    let middle = rect.center().y;
    let mut left = rect.left() + PADDING;
    if has_picture(section) {
        let center = pos2(left + PICTURE / 2.0, middle);
        picture(painter, center, section, value, is_possible);
        left += PICTURE + SPACE;
    }
    let text = text(section, value);
    let is_empty = text.is_empty();
    let text = painter.layout_no_wrap(text, theme::body(), color);
    let at = pos2(left, middle - text.size().y / 2.0);
    let after = left + text.size().x;
    painter.galley(at, text, color);
    if has_number && photos > 0 {
        let left = if is_empty { after } else { after + SPACE };
        let align = Align2::LEFT_CENTER;
        let at = pos2(left, middle);
        painter.text(at, align, count(photos), theme::small(), theme::WEAK_TEXT);
    }
    response.on_hover_text(format!("{name}: {}", plural(photos, "photo")))
}

fn picture(painter: &Painter, center: Pos2, section: Section, value: &Value, is_possible: bool) {
    let color = if is_possible {
        theme::TEXT
    } else {
        theme::GONE
    };
    let square = Rect::from_center_size(center, vec2(12.0, 12.0));
    match (section, value) {
        (Section::Ratings, Value::Missing) => marks::empty_star(painter, center, 7.0, color),
        (_, Value::Stars(_)) => marks::star(painter, center, 7.0, color),
        (_, Value::Rejected) => marks::cross(painter, center, 6.5, Stroke::new(1.6, color)),
        (_, Value::Label(label)) if is_possible => marks::label(painter, square, label),
        // Its color, but no more than a hint of it.
        (_, Value::Label(label)) => {
            let faint = theme::label_color(label).gamma_multiply(0.3);
            painter.rect_filled(square, CornerRadius::same(2), faint);
        }
        _ => {
            let stroke = Stroke::new(1.2, color);
            let square = square.shrink(0.5);
            painter.rect_stroke(square, CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
    }
}
