//! Short messages over the photos. None of them asks for anything.

use std::borrow::Cow;

use culler_xmp::Rating;
use eframe::egui::{
    Align2, Area, Color32, CornerRadius, Frame, Id, Label, Margin, Order, Rect, RichText, Role,
    Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};

use super::{loupe_bar, marks, status};
use crate::app::{CullerApp, Message, Said};
use crate::library::PUT_RIGHT_FIRST;
use crate::theme;

/// How long the rating just given is shown.
const MARKS_TIME: f64 = 1.2;
/// How long a sentence is shown.
const TEXT_TIME: f64 = 6.0;
/// The size of the text that says how large the photo is shown.
const LARGE: f32 = 28.0;
/// How wide that is at most.
const ZOOM_WIDTH: f32 = 170.0;
/// How wide a message may get.
const WIDTH: f32 = 560.0;

fn frame() -> Frame {
    Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, Color32::from_gray(0x4a)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(12, 7))
}

/// Shows what is to be said for a moment, at the lower end of `rect`.
pub fn show(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    said(ui, app, rect);
    zoom(ui, app, rect);
}

fn said(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    let Some(said) = app.message.said.clone() else {
        return;
    };
    let now = ui.input(|input| input.time);
    let since = *app.message.since.get_or_insert(now);
    let time = match said {
        Said::Text(_) => TEXT_TIME,
        Said::Marks { .. } => MARKS_TIME,
    };
    let left = time - (now - since);
    if left <= 0.0 {
        app.message = Message::default();
        // Another text may be waiting for the place.
        ui.ctx().request_repaint();
        return;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(left));
    // A sentence stays longer, so a click on it closes it, rather than reach a
    // photo or a star that cannot be seen.
    let is_text = matches!(said, Said::Text(_));
    let area = Area::new(Id::unique("message"))
        .order(Order::Middle)
        .movable(false)
        .interactable(is_text)
        .sense(if is_text {
            Sense::CLICK
        } else {
            Sense::hover()
        })
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(rect.center_bottom() - vec2(0.0, app.message.raised + 22.0))
        .constrain_to(rect)
        .fade_in(false);
    let shown = area.show(ui.ctx(), |ui| {
        ui.set_max_width((rect.width() - 24.0).clamp(0.0, WIDTH));
        frame().show(ui, |ui| match said {
            Said::Text(text) => {
                ui.add(Label::new(text).wrap());
            }
            Said::Marks {
                name,
                rating,
                label,
            } => {
                ui.horizontal(|ui| {
                    if let Some(name) = name {
                        ui.label(RichText::new(name).color(theme::WEAK_TEXT));
                    }
                    rating_marks(ui, rating);
                    if let Some(label) = label {
                        let size = vec2(26.0, 13.0);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        marks::label(ui.painter(), rect, &label);
                        ui.label(theme::label_name(&label));
                    }
                });
            }
        });
    });
    let place = shown.response.rect;
    if is_text && shown.response.clicked() {
        app.message = Message::default();
    } else {
        let taken = taken_by(rect, place, ZOOM_WIDTH);
        app.loupe.zoom_raised = app.loupe.zoom_raised.max(taken);
    }
}

/// How large the photo is shown, for a moment after that has changed. Above all
/// other messages, which are of more use later.
fn zoom(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    let (Some(since), Some(view)) = (app.loupe.zoomed, app.loupe_view()) else {
        return;
    };
    let text = loupe_bar::zoom_text(view);
    let left = MARKS_TIME - (ui.input(|input| input.time) - since);
    if left <= 0.0 {
        app.loupe.zoomed = None;
        return;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(left));
    Area::new(Id::unique("zoom"))
        .order(Order::Middle)
        .interactable(false)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(rect.center_bottom() - vec2(0.0, app.loupe.zoom_raised + 22.0))
        .constrain_to(rect)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            frame().show(ui, |ui| {
                ui.add(Label::new(RichText::new(crate::words::said(&text)).size(LARGE)).extend());
            });
        });
}

/// Five stars, or that the photo is rejected.
fn rating_marks(ui: &mut Ui, rating: Option<Rating>) {
    if rating == Some(Rating::Rejected) {
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
        let stroke = Stroke::new(2.4, theme::TEXT);
        marks::cross(ui.painter(), rect.center(), 8.0, stroke);
        ui.label("Rejected");
        return;
    }
    let stars = match rating {
        Some(Rating::Stars(stars)) => stars,
        _ => 0,
    };
    let (rect, response) = ui.allocate_exact_size(vec2(5.0 * 23.0, 20.0), Sense::hover());
    response.widget_info(|| {
        let text = format!("Now {}", status::plural(stars.into(), "star"));
        WidgetInfo::labeled(Role::Label, true, text)
    });
    for star in 0..5 {
        let x = rect.left() + (f32::from(star) + 0.5) * 23.0;
        let center = pos2(x, rect.center().y);
        if star < stars {
            marks::star(ui.painter(), center, 9.5, theme::TEXT);
        } else {
            marks::empty_star(ui.painter(), center, 9.5, theme::FAINT);
        }
    }
}

/// In full screen the list of problems is hidden, but not that there is one.
pub fn errors(ui: &Ui, app: &mut CullerApp, rect: Rect) {
    let new = app
        .other_errors()
        .count()
        .checked_sub(app.loupe.known_errors);
    let mut lines = Vec::from_iter(app.problem.clone());
    lines.extend(app.settings_problem().map(str::to_owned));
    if app.library.leftover().is_some() && !app.loupe.knew_leftover {
        lines.push("Work on files was cut off. Esc shows what to do.".to_owned());
    }
    if let Some(count @ 1..) = new {
        let is_lost = app.library.unsaved().iter().any(|it| it.reason.is_some());
        lines.push(if is_lost {
            let what = status::plural(count, "rating or label change");
            let verb = if count == 1 { "was" } else { "were" };
            format!("{what} {verb} not saved. Esc shows the reason.")
        } else {
            let what = status::plural(count, "problem");
            format!("{what} with files. Esc shows more.")
        });
    }
    lines.extend((app.library.notice()).map(|it| in_place(app, it).into_owned()));
    lines.extend(app.library.folder_fault().map(str::to_owned));
    if app.problem.is_none() {
        lines.extend(app.library.decoder_fault().map(str::to_owned));
    }
    if lines.is_empty() {
        return;
    }
    let shown = Area::new(Id::unique("problems in full screen"))
        .order(Order::Middle)
        .interactable(false)
        .fixed_pos(rect.left_bottom() + vec2(12.0, -12.0))
        .pivot(Align2::LEFT_BOTTOM)
        .constrain_to(rect)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(rect.width() * 0.4);
            frame().show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                    marks::warning(ui.painter(), rect.center(), 6.5, theme::TEXT);
                    ui.vertical(|ui| {
                        for line in lines {
                            ui.add(Label::new(line).wrap());
                        }
                    });
                });
            });
        });
    make_room(app, rect, shown.response.rect);
}

/// `text`, which may say where a message is. In full screen it is nowhere.
pub fn in_place<'a>(app: &CullerApp, text: &'a str) -> Cow<'a, str> {
    match app.is_full_screen() && text.starts_with(PUT_RIGHT_FIRST) {
        true => format!("{PUT_RIGHT_FIRST} Leave full screen to see what to do.").into(),
        false => text.into(),
    }
}

/// Lets what is shown for a moment go above another message at `place`, if there
/// is no room beside it.
pub fn make_room(app: &mut CullerApp, rect: Rect, place: Rect) {
    let raised = &mut app.message.raised;
    *raised = raised.max(taken_by(rect, place, WIDTH));
    let raised = &mut app.loupe.zoom_raised;
    *raised = raised.max(taken_by(rect, place, ZOOM_WIDTH));
}

/// The height that something at `place` takes at the lower end of `rect`, from
/// something in the middle that is `width` wide.
fn taken_by(rect: Rect, place: Rect, width: f32) -> f32 {
    let half = (width / 2.0).min(rect.width() / 2.0) + 12.0;
    let middle = rect.center().x - half..=rect.center().x + half;
    match place.right() > *middle.start() && place.left() < *middle.end() {
        true => rect.bottom() - place.top(),
        false => 0.0,
    }
}

/// Why there is no photo.
pub fn in_the_middle(ui: &Ui, rect: Rect, text: &str) {
    let width = (rect.width() - 40.0).clamp(80.0, 440.0);
    let font = theme::body();
    let color = theme::WEAK_TEXT;
    let galley = ui.painter().layout(text.to_owned(), font, color, width);
    let place = Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
    announce(ui, place, text);
    ui.painter().galley(place.min, galley, color);
}

/// Something about the image, in its lower right corner.
pub fn in_the_corner(ui: &Ui, app: &mut CullerApp, rect: Rect, text: &str) {
    in_a_steady_corner(ui, app, rect, text, text);
}

/// The same for a text that changes, and never takes more room than `widest`.
pub fn in_a_steady_corner(ui: &Ui, app: &mut CullerApp, rect: Rect, text: &str, widest: &str) {
    let width = (rect.width() - 40.0).clamp(80.0, 420.0);
    let font = theme::small();
    let galley = ui
        .painter()
        .layout(text.to_owned(), font.clone(), theme::TEXT, width);
    let size = match text == widest {
        true => galley.size(),
        false => {
            let widest = widest.to_owned();
            let widest = ui.painter().layout(widest, font, theme::TEXT, width);
            galley.size().max(widest.size())
        }
    };
    let corner = rect.right_bottom() - vec2(18.0, 14.0);
    let margin = vec2(8.0, 4.0);
    let mut place = Align2::RIGHT_BOTTOM.anchor_size(corner, size);
    // The count stays where it is.
    if let Some(count) = app.loupe.count
        && place.expand2(margin).intersects(count)
    {
        place = place.translate(vec2(0.0, count.top() - 6.0 - margin.y - place.bottom()));
    }
    announce_as(ui, place, widest, text);
    let plate = place.expand2(margin);
    make_room(app, rect, plate);
    let fill = theme::PANEL.gamma_multiply(0.9);
    ui.painter().rect_filled(plate, CornerRadius::same(4), fill);
    ui.painter().galley(place.min, galley, theme::TEXT);
}

/// For assistive technology.
pub fn announce(ui: &Ui, rect: Rect, text: &str) {
    announce_as(ui, rect, text, text);
}

/// The same under a `name` that stays while the text changes.
fn announce_as(ui: &Ui, rect: Rect, name: &str, text: &str) {
    let response = ui.interact(
        rect,
        Id::unique(("state of the photo", name, rect.min.round().to_string())),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
}
