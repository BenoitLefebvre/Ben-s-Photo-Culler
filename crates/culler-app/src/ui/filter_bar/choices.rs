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
    fit: Option<Fit>,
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

/// How far apart the buttons are.
#[derive(Clone, Copy)]
struct Fit {
    /// How much wider each is for its number of photos, or 0 without numbers.
    number: f32,
    padding: f32,
    /// Between ratings and labels.
    apart: f32,
}

/// The same ones are always there, so that each keeps its place: those without
/// photos are gray. Labels of other apps come after the usual ones.
fn choices(labels: &List) -> [(Section, Vec<Value>); 2] {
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
    let mut all = vec![Value::Missing];
    all.extend(usual.map(Value::Label));
    let listed = labels.options.values.iter().map(|(value, _)| value);
    let others = listed.filter(|value| matches!(value, Value::Label(Label::Other(_))));
    all.extend(others.cloned());
    [(Section::Ratings, ratings), (Section::Labels, all)]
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
    let groups = choices(&state.labels);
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
        2.0 * fit.padding + PICTURE + text + fit.number
    };
    let whole = |fit: Fit| {
        let each = groups
            .iter()
            .flat_map(|(section, values)| values.iter().map(|value| (*section, value)));
        fit.apart
            + each
                .map(|(section, value)| width(fit, section, value))
                .sum::<f32>()
    };
    let fit = state.fit.filter(|_| is_held).unwrap_or_else(|| {
        // As wide as the largest number there can be, so that nothing moves when
        // the numbers change, nor between folders of the usual size.
        let digits = count(app.library.photos().len()).len().max(3);
        let fit = |number, padding, apart| Fit {
            number,
            padding,
            apart,
        };
        let number = SPACE + width_of("0".repeat(digits), theme::small());
        let fits = [
            fit(number, 6.0, 13.0),
            fit(0.0, 6.0, 13.0),
            fit(0.0, 4.0, 9.0),
        ];
        let fitting = fits.into_iter().find(|fit| whole(*fit) <= room);
        fitting.unwrap_or(fit(0.0, 2.0, 7.0))
    });
    state.fit = Some(fit);

    let all = whole(fit);
    let (row, _) = ui.allocate_exact_size(vec2(all.min(room), BUTTON), Sense::hover());
    let mut child = ui.new_child(UiBuilder::new().max_rect(row));
    let area = ScrollArea::horizontal()
        .id_salt("choices")
        .auto_shrink(false)
        // It would cover the buttons. There is more than fits only with many
        // labels of other apps in a small window.
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
    area.show(&mut child, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(all, BUTTON), Sense::hover());
        let mut left = all.left();
        for (index, (section, values)) in groups.iter().enumerate() {
            if index > 0 {
                let stroke = Stroke::new(1.0, theme::SELECTED);
                let line = left + fit.apart / 2.0;
                ui.painter().vline(line, all.y_range().shrink(2.0), stroke);
                left += fit.apart;
            }
            for value in values {
                let size = vec2(width(fit, *section, value), BUTTON);
                let rect = Rect::from_min_size(pos2(left, all.top()), size);
                left += size.x;
                let response = choice(ui, app, rect, *section, value, fit);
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
        painter.text(at, align, count(photos), theme::small(), theme::WEAK_TEXT);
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
