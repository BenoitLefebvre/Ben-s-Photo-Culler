//! Ratings and labels in the toolbar, to filter by them with one click each.

use culler_core::{Section, Value};
use culler_xmp::Label;
use eframe::egui::scroll_area::ScrollBarVisibility;
use eframe::egui::{
    Align2, Color32, CornerRadius, Painter, Pos2, Rect, Response, Role, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use super::super::{marks, status::count, status::plural};
use super::{List, is_clicked, names::name};
use crate::app::CullerApp;
use crate::theme;

const PICTURE: f32 = 14.0;
/// Between the picture, the text and the number of photos.
const SPACE: f32 = 4.0;
const BUTTON: f32 = 22.0;

/// The ratings and labels in the toolbar.
#[derive(Default)]
pub struct Choices {
    /// Only for the labels of other apps.
    labels: List,
    /// Where they were in the last frame, with the button after them.
    pub(super) area: Option<Rect>,
    /// How much room the right end of the toolbar needs.
    pub(super) right: Option<f32>,
}

impl Choices {
    /// To be called before another folder is opened.
    pub fn forget_labels(&mut self) {
        self.labels = List::default();
    }
}

/// How far apart the buttons are. Only the width of the window decides that, so
/// that each has the same place in every folder.
#[derive(Clone, Copy)]
struct Fit {
    /// How much wider each is for its number of photos, or 0 without numbers.
    number: f32,
    padding: f32,
    /// Between ratings and labels.
    apart: f32,
}

/// The same ones are always there: those without photos are gray.
fn usual() -> [(Section, Vec<Value>); 2] {
    let mut ratings = vec![Value::Missing];
    ratings.extend((1..=5).map(Value::Stars));
    ratings.push(Value::Rejected);
    let usual = [
        Label::Red,
        Label::Yellow,
        Label::Green,
        Label::Blue,
        Label::Purple,
    ];
    let mut labels = vec![Value::Missing];
    labels.extend(usual.map(Value::Label));
    [(Section::Ratings, ratings), (Section::Labels, labels)]
}

/// The labels of other apps, which come after the usual ones.
fn others(labels: &List) -> Vec<Value> {
    let listed = labels.options.values.iter().map(|(value, _)| value);
    let others = listed.filter(|value| matches!(value, Value::Label(Label::Other(_))));
    others.cloned().collect()
}

/// `number` in no more room than `9,999` needs.
fn short(number: usize) -> String {
    match number {
        ..10_000 => count(number),
        10_000..1_000_000 => format!("{}k", number / 1000),
        _ => format!("{}M", number / 1_000_000),
    }
}

/// What is written beside the picture.
fn text(section: Section, value: &Value) -> String {
    match (section, value) {
        (Section::Ratings, Value::Missing) => "0".to_owned(),
        (_, Value::Stars(stars)) => stars.to_string(),
        _ => String::new(),
    }
}

/// What a click does. Not only the name of the value: the stars of a photo are
/// called that too.
fn purpose(section: Section, value: &Value) -> String {
    match (section, value) {
        (Section::Ratings, Value::Missing) => "Show photos without a rating".to_owned(),
        (Section::Labels, Value::Missing) => "Show photos without a label".to_owned(),
        (_, Value::Rejected) => "Show rejected photos".to_owned(),
        (Section::Labels, _) => format!("Show photos with the label {}", name(section, value)),
        _ => format!("Show photos with {}", name(section, value)),
    }
}

/// Takes as much of `room` as it needs.
pub fn show(ui: &mut Ui, app: &mut CullerApp, room: f32) {
    let state = &mut app.filter_choices;
    let is_held = state
        .area
        .is_some_and(|area| ui.rect_contains_pointer(area));
    if let Some(options) = app.summary.options.get(&Section::Labels) {
        state.labels.follow(options, app.summary.number, is_held);
    }
    let (usual, others) = (usual(), others(&state.labels));
    let painter = ui.painter().clone();
    let width_of = |text: String, font| {
        let text = painter.layout_no_wrap(text, font, theme::TEXT);
        text.size().x
    };
    let width = |fit: Fit, section: Section, value: &Value| {
        let text = match text(section, value) {
            text if text.is_empty() => 0.0,
            text => SPACE + width_of(text, theme::body()),
        };
        (2.0 * fit.padding + PICTURE + text + fit.number).ceil()
    };
    let whole = |fit: Fit| {
        let each = usual
            .iter()
            .flat_map(|(section, values)| values.iter().map(|value| (*section, value)));
        let each = each.map(|(section, value)| width(fit, section, value));
        fit.apart + each.sum::<f32>()
    };
    let fit = |number, padding, apart| Fit {
        number,
        padding,
        apart,
    };
    let label = |fit: Fit| 2.0 * fit.padding + PICTURE + fit.number;
    let number = (SPACE + width_of("0,000".to_owned(), theme::small())).ceil();
    let (roomy, plain, tight) = (
        fit(number, 4.5, 13.0),
        fit(0.0, 6.0, 13.0),
        fit(0.0, 3.5, 9.0),
    );
    // There is always a place for a label of another app, or for two without
    // their numbers.
    let fit = match room {
        _ if whole(roomy) + label(roomy) <= room => roomy,
        _ if whole(plain) + 2.0 * label(plain) <= room => plain,
        _ => tight,
    };
    let fixed = whole(fit);
    let left = (room - fixed).max(0.0);
    let all = |fit: Fit| others.len() as f32 * label(fit);
    let other_fit = match all(fit) <= left {
        true => fit,
        false => Fit { number: 0.0, ..fit },
    };
    // Kept free, so that the first one moves nothing.
    let free = if fit.number > 0.0 { label(fit) } else { 0.0 };
    let taken = all(other_fit).clamp(free, left.max(free));

    let (row, _) = ui.allocate_exact_size(vec2(fixed + taken, BUTTON), Sense::hover());
    let mut place = |ui: &Ui, left: &mut f32, fit: Fit, section: Section, value: &Value| {
        let size = vec2(width(fit, section, value), BUTTON);
        let rect = Rect::from_min_size(pos2(*left, row.top()), size);
        *left += size.x;
        let response = choice(ui, app, rect, section, value, fit);
        if is_clicked(app, &response) {
            app.filter.toggle(section, value.clone());
        }
    };
    let mut left = row.left();
    for (index, (section, values)) in usual.iter().enumerate() {
        if index > 0 {
            let stroke = Stroke::new(1.0, theme::SELECTED);
            let line = left + fit.apart / 2.0;
            ui.painter().vline(line, row.y_range().shrink(2.0), stroke);
            left += fit.apart;
        }
        for value in values {
            place(ui, &mut left, fit, *section, value);
        }
    }
    if others.is_empty() {
        return;
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(row.with_min_x(left)));
    let area = ScrollArea::horizontal()
        .id_salt("labels of other apps")
        .auto_shrink(false)
        // It would cover the buttons.
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
    area.show(&mut child, |ui| {
        let size = vec2(all(other_fit), BUTTON);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut left = area.left();
        for value in &others {
            place(ui, &mut left, other_fit, Section::Labels, value);
        }
    });
}

fn choice(
    ui: &Ui,
    app: &CullerApp,
    rect: Rect,
    section: Section,
    value: &Value,
    fit: Fit,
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
    let purpose = purpose(section, value);
    response.widget_info(|| {
        let text = format!("{purpose} ({})", count(photos));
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

    let color = match (is_checked, is_possible) {
        (true, _) => theme::ACCENT,
        (false, true) => theme::TEXT,
        (false, false) => theme::GONE,
    };
    let middle = rect.center().y;
    let left = rect.left() + fit.padding;
    let center = pos2(left + PICTURE / 2.0, middle);
    picture(painter, center, section, value, color, is_possible);
    let left = left + PICTURE + SPACE;
    let text = text(section, value);
    let is_empty = text.is_empty();
    let text = painter.layout_no_wrap(text, theme::body(), color);
    let at = pos2(left, middle - text.size().y / 2.0);
    let after = left + text.size().x;
    painter.galley(at, text, color);
    if fit.number > 0.0 && photos > 0 {
        let left = if is_empty { after } else { after + SPACE };
        let align = Align2::LEFT_CENTER;
        let at = pos2(left, middle);
        painter.text(at, align, short(photos), theme::small(), theme::WEAK_TEXT);
    }
    response.on_hover_text(format!("{purpose}\n{}", plural(photos, "photo")))
}

fn picture(
    painter: &Painter,
    center: Pos2,
    section: Section,
    value: &Value,
    color: Color32,
    is_possible: bool,
) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_numbers_are_shortened() {
        let numbers = [0, 999, 1000, 9999, 10_000, 12_999, 999_999, 2_500_000];
        let expected = ["0", "999", "1,000", "9,999", "10k", "12k", "999k", "2M"];
        assert_eq!(numbers.map(short), expected);
    }
}
