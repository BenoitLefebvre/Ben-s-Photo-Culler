//! The windows that correct the clocks of cameras.

use culler_core::{Correction, PhotoId};
use eframe::egui::{
    Align, Align2, Button, Color32, CornerRadius, DragValue, Frame, Id, Key, Label, Layout, Margin,
    Modal, Rect, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
    WidgetInfo, vec2,
};

use super::facts::taken;
use super::status::{count, plural};
use super::{grid, marks};
use crate::app::{AROUND, Cameras, ClockWindow, CullerApp, Draft, Moment};
use crate::library::{CameraPhotos, Size};
use crate::theme;

const MARGIN: i8 = 18;
const WIDTH: f32 = 600.0;
/// What the window has above and below the list of cameras.
const REST: f32 = 250.0;
const PICTURE: Vec2 = vec2(84.0, 60.0);

/// How the photos of one moment look in the question.
const QUESTION_WIDTH: f32 = 724.0;
/// In a lower window than this, the pictures of the question get smaller, by
/// `LESS_PICTURE` at most.
const QUESTION_ROOM: f32 = 590.0;
const LESS_PICTURE: f32 = 90.0;
const CARD: Vec2 = vec2(355.0, 256.0);
const CARD_PICTURE: f32 = 172.0;
const SMALL_PICTURE: f32 = 64.0;
/// The space for what follows from the answer, which is kept free before.
const OUTCOME: f32 = 178.0;

/// What the user has decided.
enum Decision {
    Cancel,
    Apply,
    AskAbout([PhotoId; 2]),
}

/// The entries of the sort menu.
pub fn menu(ui: &mut Ui, app: &mut CullerApp) {
    ui.separator();
    let tip = "Correct the time of a camera whose clock was wrong";
    let button = ui.selectable_label(false, "Camera clocks…");
    if button.on_hover_text(tip).clicked() {
        app.open_clocks();
    }
    same_moment(ui, app, &app.targets());
}

/// The entry about these two photos, for any menu.
pub fn same_moment(ui: &mut Ui, app: &mut CullerApp, photos: &[PhotoId]) {
    let tip = "Select one photo of each of two cameras, taken at the same moment. \
               They tell how to correct the clock.";
    let button = ui.selectable_label(false, "Taken at the same moment…");
    if button.on_hover_text(tip).clicked() {
        app.ask_same_moment(photos);
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    // It comes back once the other question is answered.
    if app.quit.is_open() {
        return;
    }
    let mut window = std::mem::take(&mut app.clocks);
    if !app.renew_clock_window(&mut window) {
        return;
    }
    // egui ends the typing before this is drawn.
    let is_typing = matches!(&window, ClockWindow::Cameras(list) if list.is_typing);
    let frame = Frame::popup(ui.style()).inner_margin(MARGIN);
    let modal = Modal::new(Id::unique("clocks")).frame(frame);
    let shown = modal.show(ui.ctx(), |ui| match &mut window {
        ClockWindow::None => None,
        ClockWindow::Cameras(list) => cameras(ui, app, list),
        ClockWindow::Moment(moment) => question(ui, app, moment),
    });
    if let ClockWindow::Cameras(list) = &mut window {
        list.is_typing = ui.ctx().text_edit_focused();
    }
    if shown.inner.is_some() {
        app.note_closed(ui.ctx());
    }
    let is_escape = ui.input(|input| input.key_pressed(Key::Escape));
    // While a number is typed, this key takes back only that.
    let is_cancelled = is_escape && !is_typing;
    match shown.inner.or(is_cancelled.then_some(Decision::Cancel)) {
        None => app.clocks = window,
        Some(Decision::Cancel) => {}
        Some(Decision::AskAbout(photos)) => app.ask_same_moment(&photos),
        Some(Decision::Apply) => match window {
            ClockWindow::None => {}
            ClockWindow::Cameras(list) => app.apply_cameras(&list),
            ClockWindow::Moment(moment) => {
                if let Some(outcome) = moment.outcome {
                    app.apply_outcome(outcome);
                }
            }
        },
    }
}

fn weak(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text).color(theme::WEAK_TEXT);
    ui.add(Label::new(text).wrap());
}

/// The button that is meant to be used, and the one to leave.
fn buttons(ui: &mut Ui, name: &str, is_enabled: bool) -> Option<Decision> {
    let mut decision = None;
    // One row, or it would fill the height that the window had before.
    let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
        let main = Button::new(RichText::new(name).strong());
        if ui.add_enabled(is_enabled, main).clicked() {
            decision = Some(Decision::Apply);
        }
        if ui.button("Cancel").clicked() {
            decision = Some(Decision::Cancel);
        }
    });
    decision
}

fn cameras(ui: &mut Ui, app: &mut CullerApp, list: &mut Cameras) -> Option<Decision> {
    let screen = ui.ctx().content_rect().size();
    ui.set_width(WIDTH.min(screen.x - 60.0));
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.heading("Camera clocks");
    let folder = app.settings.last_folder.as_deref();
    let folder = folder.map_or_else(String::new, crate::tree::name);
    let hidden = app.hidden_by().map_or_else(String::new, |what| {
        format!(", also for photos hidden by {what}")
    });
    weak(
        ui,
        format!(
            "Correct a camera whose clock was wrong. This counts for “{folder}” \
             and the folders in it{hidden}."
        ),
    );
    let mut decision = None;
    ui.horizontal_wrapped(|ui| {
        let pair: Option<[PhotoId; 2]> = app.targets().try_into().ok();
        let Some(pair) = pair else {
            weak(
                ui,
                "The easy way: select two photos of the same moment, one from each camera, \
                 then choose “Taken at the same moment…” in the sort menu.",
            );
            return;
        };
        weak(ui, "Are the two selected photos of the same moment?");
        if ui.button("Compare them…").clicked() {
            decision = Some(Decision::AskAbout(pair));
        }
    });
    ui.add_space(4.0);
    ScrollArea::vertical()
        .max_height((screen.y - REST - 2.0 * f32::from(MARGIN)).max(120.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for known in &list.cameras {
                ui.push_id(known.camera.text(), |ui| {
                    if let Some(draft) = list.drafts.get_mut(&known.camera) {
                        camera(ui, app, known, draft);
                    }
                });
            }
        });
    if list.unread > 0 {
        weak(
            ui,
            format!("Still reading {}…", plural(list.unread, "photo")),
        );
    } else if list.cameras.is_empty() {
        weak(
            ui,
            "No photo here says when it was taken, and with which camera.",
        );
    }
    if list.unknown > 0 && !list.cameras.is_empty() {
        let text = match list.unknown {
            1 => "1 photo without a time or a camera stays as it is.".to_owned(),
            many => format!(
                "{} photos without a time or a camera stay as they are.",
                count(many)
            ),
        };
        weak(ui, text);
    }
    ui.add_space(4.0);
    weak(
        ui,
        "Nothing is written to the photos, so other apps still see the camera's own time. \
         Renaming the photos by time carries the right order over to them.",
    );
    ui.add_space(4.0);
    let has_changes = !app.clock_changes(list).is_empty();
    decision.or(buttons(ui, "Apply", has_changes))
}

fn camera(ui: &mut Ui, app: &mut CullerApp, known: &CameraPhotos, draft: &mut Draft) {
    let frame = Frame::new()
        .fill(theme::HOVERED)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(8));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let (area, _) = ui.allocate_exact_size(PICTURE, Sense::hover());
            if let Some(id) = known.first {
                picture(ui, app, id, area);
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&known.name).strong());
                    let all = known.elsewhere.values().map(|(_, count)| count);
                    let all = known.count + all.sum::<usize>();
                    ui.label(RichText::new(plural(all, "photo")).color(theme::WEAK_TEXT));
                });
                if known.count > 0 {
                    numbers(ui, known, draft);
                    example(ui, app, known, *draft);
                }
                notes(ui, app, known);
            });
        });
    });
}

/// The fields for the correction.
fn numbers(ui: &mut Ui, known: &CameraPhotos, draft: &mut Draft) {
    let name = &known.name;
    ui.horizontal(|ui| {
        ui.label("Make its photos");
        ui.spacing_mut().item_spacing.x = 4.0;
        for (is_earlier, word) in [(false, "later"), (true, "earlier")] {
            let choice = ui.selectable_label(draft.is_earlier == is_earlier, word);
            choice.widget_info(|| {
                let is_chosen = draft.is_earlier == is_earlier;
                let text = format!("Make the photos of the {name} {word}");
                WidgetInfo::selected(Role::RadioButton, true, is_chosen, text)
            });
            if choice.clicked() {
                draft.is_earlier = is_earlier;
            }
        }
        ui.label("by");
        let units = [
            ("days", " d"),
            ("hours", " h"),
            ("minutes", " min"),
            ("seconds", " s"),
        ];
        let (mut is_in_use, mut has_changed) = (false, false);
        for ((unit, suffix), part) in units.into_iter().zip(&mut draft.parts) {
            // Each takes more than usual, so that 90 minutes can be typed as
            // such, and more than can count, which the draft then says.
            let field = DragValue::new(part).range(0..=2 * Correction::MOST);
            let field = ui.add(field.suffix(suffix).speed(0.1).max_decimals(0));
            is_in_use |= field.has_focus() || field.dragged();
            has_changed |= field.changed();
            field.on_hover_text(format!("Click to type the {unit}, or drag"));
        }
        if has_changed {
            draft.changed();
        }
        if !is_in_use {
            draft.tidy();
        }
        let is_set = draft.correction() != Correction::NONE;
        if ui.add_enabled(is_set, Button::new("Reset")).clicked() {
            *draft = Draft::new(Correction::NONE);
        }
    });
    if draft.is_limited() {
        ui.label("A clock can be corrected by at most 100 years, so that is what counts.");
    }
}

/// What the correction does to the first photo.
fn example(ui: &mut Ui, app: &CullerApp, known: &CameraPhotos, draft: Draft) {
    let reading = known.first.and_then(|id| app.library.reading(id));
    let Some(own) = reading.and_then(|reading| reading.own) else {
        return;
    };
    let correction = draft.correction();
    let text = match correction {
        Correction::NONE => format!("First photo: {}", taken(own)),
        _ => format!(
            "First photo: {} instead of {}",
            taken(correction.apply(own)),
            taken(own)
        ),
    };
    weak(ui, text);
}

fn notes(ui: &mut Ui, app: &CullerApp, known: &CameraPhotos) {
    let root = app.settings.last_folder.as_deref();
    let nearest = root.and_then(|root| app.library.clocks().nearest(root, &known.camera));
    if let Some((folder, _)) = nearest.filter(|(folder, _)| Some(*folder) != root) {
        let name = crate::tree::name(folder);
        weak(
            ui,
            format!("Corrected in “{name}”. A change here counts only for this folder."),
        );
    }
    for (folder, (correction, number)) in &known.elsewhere {
        let name = crate::tree::name(folder);
        let photos = plural(*number, "photo");
        let correction = match *correction {
            Correction::NONE => "no correction".to_owned(),
            other => other.to_string(),
        };
        weak(
            ui,
            format!("Not for {photos} in “{name}”, which has its own: {correction}."),
        );
    }
    if !known.camera.has_serial() {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
            marks::warning(ui.painter(), rect.center(), 6.0, theme::TEXT);
            let text = "These photos do not say which body took them. If you used two of this \
                        model, both are corrected.";
            ui.add(Label::new(text).wrap());
        });
    }
}

fn picture(ui: &Ui, app: &mut CullerApp, id: PhotoId, area: Rect) {
    let look = app.look;
    let mut get = |size| app.textures.get(ui.ctx(), &mut app.library, id, size, look);
    let pixels = area.size().max_elem() * ui.pixels_per_point();
    let is_large = pixels > Size::Grid.max_edge().unwrap_or(0) as f32 / 2.0;
    let large = is_large.then(|| get(Size::Large)).flatten();
    match large.or_else(|| get(Size::Grid)) {
        Some(texture) => {
            let place = grid::fit(texture.resolution_vec2(), area);
            grid::paint_image(ui.painter(), &texture, place, Color32::WHITE);
        }
        None => {
            let shape = grid::fit(vec2(3.0, 2.0), area);
            ui.painter().rect_filled(shape, 0.0, theme::PLACEHOLDER);
        }
    }
}

fn question(ui: &mut Ui, app: &mut CullerApp, moment: &mut Moment) -> Option<Decision> {
    let screen = ui.ctx().content_rect().size();
    let width = QUESTION_WIDTH.min(screen.x - 60.0);
    let less = (QUESTION_ROOM - screen.y).clamp(0.0, LESS_PICTURE);
    let gap = QUESTION_WIDTH - 2.0 * CARD.x;
    let size = vec2((width - gap) / 2.0, CARD.y - less);
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.heading("Which camera shows the right time?");
    let times = moment
        .photos
        .map(|id| app.photo(id).and_then(|it| it.captured));
    let apart = match times {
        [Some(a), Some(b)] => Correction::from_seconds(a.abs_diff(b).try_into().unwrap_or(0)),
        _ => None,
    };
    let apart = match apart.unwrap_or_default() {
        Correction::NONE => "Their times are the same.".to_owned(),
        apart => format!("Their times are {} apart.", apart.size()),
    };
    weak(
        ui,
        format!("If both photos are of the same moment, one of the clocks was wrong. {apart}"),
    );
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for at in 0..2 {
            if card(ui, app, moment, at, size) {
                app.answer(moment, at);
            }
        }
    });
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, OUTCOME), Sense::hover());
    outcome(&mut within(ui, rect), app, moment);
    ui.add_space(2.0);
    let Some(right) = moment.right else {
        return buttons(ui, "Correct the other camera", false);
    };
    let name = moment.camera_name(&app.library, moment.photos[1 - right]);
    let is_new = moment
        .outcome
        .as_ref()
        .is_some_and(|it| !it.forecast.changed.is_empty());
    buttons(ui, &format!("Correct the {name}"), is_new)
}

/// For what goes from top to bottom in a place that is taken already.
fn within(ui: &mut Ui, rect: Rect) -> Ui {
    let layout = Layout::top_down(Align::Min);
    ui.new_child(UiBuilder::new().max_rect(rect).layout(layout))
}

/// One of the two photos. True if the user says that it has the right time.
fn card(ui: &mut Ui, app: &mut CullerApp, moment: &Moment, at: usize, size: Vec2) -> bool {
    let id = moment.photos[at];
    let is_chosen = moment.right == Some(at);
    let name = moment.camera_name(&app.library, id);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let says = format!("The {name} is right");
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, is_chosen, &says));
    let fill = match (is_chosen, response.hovered()) {
        (true, _) => theme::SELECTED,
        (false, true) => theme::HOVERED,
        (false, false) => theme::GRID,
    };
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(rect, radius, fill);
    let line = match (is_chosen, response.has_focus()) {
        (true, _) => Stroke::new(2.0, theme::ACCENT),
        (false, true) => Stroke::new(1.0, theme::ACCENT),
        (false, false) => Stroke::new(1.0, theme::GONE),
    };
    ui.painter()
        .rect_stroke(rect, radius, line, StrokeKind::Inside);
    let inside = rect.shrink(8.0);
    let (area, below) =
        inside.split_top_bottom_at_y(inside.bottom() - (CARD.y - 16.0 - CARD_PICTURE));
    picture(ui, app, id, area);
    let Some(photo) = app.photo(id) else {
        return false;
    };
    let correction = app.library.reading(id).map(|reading| reading.correction);
    let correction = correction.unwrap_or_default();
    let place = below.with_min_y(below.top() + 6.0);
    {
        let ui = &mut within(ui, place);
        // The card takes the clicks.
        ui.style_mut().interaction.selectable_labels = false;
        ui.spacing_mut().item_spacing.y = 3.0;
        let time = photo.captured.map_or_else(String::new, taken);
        ui.label(RichText::new(time).size(16.0).strong());
        let file = crate::tree::name(&photo.primary);
        let about = match correction {
            Correction::NONE => file,
            other => format!("{file}, corrected by {other}"),
        };
        let about = RichText::new(about).color(theme::WEAK_TEXT);
        ui.add(Label::new(about).truncate());
        // Painted, since the card itself says so to assistive technology.
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let dot = row.left_center() + vec2(7.0, 0.0);
        let ring = Stroke::new(1.5, theme::WEAK_TEXT);
        ui.painter().circle_stroke(dot, 5.5, ring);
        if is_chosen {
            ui.painter().circle_filled(dot, 3.0, theme::ACCENT);
        }
        let text = marks::shorten(ui, &says, &theme::body(), row.width() - 22.0);
        let at = row.left_center() + vec2(22.0, 0.0);
        ui.painter()
            .text(at, Align2::LEFT_CENTER, text, theme::body(), theme::TEXT);
    }
    response.clicked()
}

/// What follows from the answer: the correction, and the new order.
fn outcome(ui: &mut Ui, app: &mut CullerApp, moment: &Moment) {
    let Some((right, outcome)) = moment.right.zip(moment.outcome.as_ref()) else {
        weak(
            ui,
            "Click the photo whose time is right. You then see what changes before \
             anything does.",
        );
        if moment.unread > 0 {
            let unread = plural(moment.unread, "photo");
            weak(ui, format!("Still reading {unread}."));
        }
        return;
    };
    let name = moment.camera_name(&app.library, moment.photos[1 - right]);
    let changed = outcome.forecast.changed.len();
    let was = |correction: Correction| match correction.seconds() {
        0 => "right".to_owned(),
        1.. => format!("{} behind", correction.size()),
        _ => format!("{} ahead", correction.size()),
    };
    let (now, before) = (outcome.correction, outcome.before);
    let was = match before {
        Correction::NONE => was(now),
        _ => format!("{}, not {}", was(now), was(before)),
    };
    // Which may be the other way than the whole correction.
    let direction = match now.seconds() > before.seconds() {
        true => "a later",
        false => "an earlier",
    };
    let photos = match changed {
        1 => "1 photo gets".to_owned(),
        many => format!("{} photos get", count(many)),
    };
    let hidden = match app.hidden_by().filter(|_| outcome.hidden > 0) {
        Some(what) => format!(", {} of them hidden by {what}", count(outcome.hidden)),
        None => String::new(),
    };
    let text = match changed {
        0 => "Both clocks agree already. Nothing changes.".to_owned(),
        _ => format!("The clock of the {name} was {was}. {photos} {direction} time{hidden}."),
    };
    ui.add(Label::new(RichText::new(text).strong()).wrap());
    if changed == 0 {
        return;
    }
    let folder = crate::tree::name(&outcome.folder);
    let folder = marks::shorten(ui, &folder, &theme::body(), 200.0);
    let mut about = format!("This counts for “{folder}” and the folders in it.");
    if moment.unread > 0 {
        let unread = plural(moment.unread, "photo");
        about += &format!(" Still reading {unread}, which may change too.");
    }
    weak(ui, about);
    weak(ui, "The photos around it in their new order:");
    let around = outcome.forecast.around.clone();
    ui.horizontal_top(|ui| {
        let gap = 6.0;
        ui.spacing_mut().item_spacing.x = gap;
        let width = (ui.available_width() - gap * (AROUND - 1) as f32) / AROUND as f32;
        for (id, time) in around {
            small(ui, app, moment, (id, time), width);
        }
    });
}

/// A photo in the new order.
fn small(
    ui: &mut Ui,
    app: &mut CullerApp,
    moment: &Moment,
    (id, time): (PhotoId, i64),
    width: f32,
) {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 1.0;
        let (area, _) = ui.allocate_exact_size(vec2(width, SMALL_PICTURE), Sense::hover());
        ui.painter().rect_filled(area, 2.0, theme::GRID);
        picture(ui, app, id, area.shrink(3.0));
        if moment.photos.contains(&id) {
            let line = Stroke::new(2.0, theme::ACCENT);
            let radius = CornerRadius::same(2);
            ui.painter()
                .rect_stroke(area, radius, line, StrokeKind::Inside);
        }
        // The day is known from the photos above.
        let time = taken(time);
        let clock = time.rsplit(' ').next().unwrap_or_default().to_owned();
        ui.label(clock);
        let name = RichText::new(moment.camera_name(&app.library, id)).font(theme::small());
        ui.add(Label::new(name.color(theme::WEAK_TEXT)).truncate());
    });
}
