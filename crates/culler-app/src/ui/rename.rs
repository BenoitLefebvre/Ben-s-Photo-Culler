//! The window for new names.

use culler_core::{
    Correction, DATE_FORMATS, PhotoId, RenameNotice, RenamedPhoto, TIME_FORMATS, Variable,
};
use eframe::egui::text::{CCursor, CCursorRange, LayoutJob, TextWrapping};
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
    Align, Align2, Button, Color32, Context, DragValue, Frame, Id, Key, Label, Layout, Modal,
    Popup, PopupCloseBehavior, Rect, RichText, Role, ScrollArea, Sense, Stroke, TextEdit,
    TextStyle, TextWrapMode, Ui, WidgetInfo, WidgetText, pos2, vec2,
};

use super::status::{count, plural};
use super::{marks, photo_menu};
use crate::app::{About, CullerApp, Names, Refusal, RenameWindow, Stage};
use crate::command::{self, Command};
use crate::theme;
use crate::tree::name;

const MARGIN: i8 = 18;
/// How large the window gets at most, with its margin.
const LARGEST: (f32, f32) = (1120.0, 840.0);
/// What is left of the app around it.
const AROUND: f32 = 12.0;
const ROW: f32 = 22.0;
/// The part of a row that the names of now get at most, and the new ones at
/// least. What there is to say gets the rest, if there is any.
const COLUMNS: [f32; 2] = [0.25, 0.35];
const COLUMN_GAP: f32 = 12.0;
/// Where the notes begin at the latest, from the right.
const NOTE: f32 = 90.0;
/// What a note keeps if a new name is longer than that: room for the sign of a
/// problem.
const SIGN: f32 = 17.0;
/// How many letters of a sample a button shows.
const SAMPLE: usize = 16;

/// What the user has decided.
enum Decision {
    Cancel,
    Rename,
    /// Only those that nothing is wrong with.
    RenameRest,
}

/// The entry in the menu of a photo.
pub fn entry(ui: &mut Ui, app: &mut CullerApp, photos: &[PhotoId]) {
    let text = match photos.len() {
        0 | 1 => "Rename…".to_owned(),
        many => format!("Rename {} photos…", count(many)),
    };
    if ui
        .add(photo_menu::with_keys(
            Button::new(text),
            &Command::Rename,
            app,
        ))
        .clicked()
    {
        app.open_rename(photos.to_vec());
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    // It comes back once the other question is answered.
    if app.quit.is_open() || app.is_correcting_clocks() {
        return;
    }
    let Some(mut window) = app.rename.take() else {
        return;
    };
    if !app.renew_rename(&mut window, ui.ctx()) || app.advance_rename(&mut window) {
        return;
    }
    // Escape ends the typing or closes a menu before this is drawn, and then it
    // does nothing else.
    let is_busy = window.is_typing || Popup::is_any_open(ui.ctx());
    let frame = Frame::popup(ui.style()).inner_margin(MARGIN);
    let modal = Modal::new(Id::unique("rename")).frame(frame);
    let shown = modal.show(ui.ctx(), |ui| contents(ui, app, &mut window));
    window.is_typing = ui.ctx().text_edit_focused();
    if shown.inner.is_some() {
        app.note_closed(ui.ctx());
    }
    let is_escape = ui.input(|input| input.key_pressed(Key::Escape));
    let is_cancelled = is_escape && !is_busy;
    match shown.inner.or(is_cancelled.then_some(Decision::Cancel)) {
        None => app.rename = Some(window),
        Some(Decision::Cancel) => {}
        Some(Decision::Rename) => {
            window.confirm();
            app.rename = Some(window);
            ui.ctx().request_repaint();
        }
        Some(Decision::RenameRest) => {
            window.confirm_rest();
            app.rename = Some(window);
            ui.ctx().request_repaint();
        }
    }
}

fn contents(ui: &mut Ui, app: &mut CullerApp, window: &mut RenameWindow) -> Option<Decision> {
    let margin = 2.0 * f32::from(MARGIN);
    let screen = ui.ctx().content_rect().size() - vec2(1.0, 1.0) * (margin + 2.0 * AROUND);
    ui.set_width(screen.x.min(LARGEST.0 - margin));
    let height = screen.y.min(LARGEST.1 - margin);
    let top = ui.cursor().top();
    ui.spacing_mut().item_spacing.y = 6.0;

    which_photos(ui, window);
    pattern(ui, app, window);
    variables(ui, window);
    clocks(ui, app, window);

    // The list gets what the rest, which is as high as in the last frame, leaves.
    let rest_id = Id::unique("rest of the rename window");
    let rest: f32 = ui.data(|data| data.get_temp(rest_id)).unwrap_or(120.0);
    let used = ui.cursor().top() - top;
    list(ui, window, (height - used - rest).max(3.0 * ROW));
    let start = ui.cursor().top();
    let decision = end(ui, window);
    let rest = ui.min_rect().bottom() - start + ui.spacing().item_spacing.y;
    ui.data_mut(|data| data.insert_temp(rest_id, rest));
    decision
}

fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).color(theme::WEAK_TEXT)
}

fn warning_sign(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
    marks::warning(ui.painter(), rect.center(), 6.0, theme::WARNING);
}

/// Lines with a warning sign.
fn warning(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        warning_sign(ui);
        let text = RichText::new(text).color(theme::WARNING);
        ui.add(Label::new(text).wrap());
    });
}

fn which_photos(ui: &mut Ui, window: &mut RenameWindow) {
    let photos = window.about.photos.len();
    ui.heading(format!("Rename {}", plural(photos, "photo")));
    let hidden = window.hidden();
    if hidden == 0 {
        return;
    }
    ui.horizontal(|ui| {
        let (text, button) = match (window.includes_hidden, hidden) {
            (false, 1) => (
                "1 more is hidden in a closed stack and is not renamed.".to_owned(),
                "Include it",
            ),
            (false, many) => (
                format!(
                    "{} more are hidden in closed stacks and are not renamed.",
                    count(many)
                ),
                "Include them",
            ),
            (true, 1) => (
                "This includes 1 that is hidden in a closed stack.".to_owned(),
                "Leave it out",
            ),
            (true, many) => (
                format!(
                    "This includes {} that are hidden in closed stacks.",
                    count(many)
                ),
                "Leave them out",
            ),
        };
        ui.label(weak(text));
        if ui.button(button).clicked() {
            window.includes_hidden = !window.includes_hidden;
            window.choices_changed();
        }
    });
}

fn field_id() -> Id {
    Id::unique("pattern for new names")
}

/// The field, the saved patterns, and what is wrong with this one.
fn pattern(ui: &mut Ui, app: &mut CullerApp, window: &mut RenameWindow) {
    ui.horizontal(|ui| {
        let label = ui.label("Pattern").id;
        let id = field_id();
        let is_early = ui.is_sizing_pass() || ui.input(|input| input.pointer.any_click());
        if window.cursor.is_some() && is_early {
            // The field is not there yet, or the click on a button would take the
            // keyboard away again.
            ui.ctx().request_repaint();
        } else if let Some(at) = window.cursor.take() {
            ui.memory_mut(|memory| memory.request_focus(id));
            put_cursor(ui.ctx(), id, at);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            saved(ui, app, window);
            let field = TextEdit::singleline(&mut window.text)
                .id(id)
                .font(TextStyle::Monospace)
                .hint_text("Text and variables")
                .desired_width(f32::INFINITY);
            if ui.add(field).labelled_by(label).changed() {
                window.text_changed();
            }
        });
    });
    // The line is always there, so that nothing moves while a pattern is typed.
    ui.scope(|ui| {
        ui.set_min_height(18.0);
        match &window.pattern {
            Err(error) => warning(ui, &error.to_string()),
            Ok(_) => {
                ui.label(weak("Type text, or click a variable to add it."));
            }
        }
    });
}

fn put_cursor(ctx: &Context, id: Id, at: usize) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let range = CCursorRange::one(CCursor::new(at));
    state.cursor.set_char_range(Some(range));
    state.store(ctx, id);
}

/// The buttons that offer the saved patterns and save this one, from the right.
fn saved(ui: &mut Ui, app: &mut CullerApp, window: &mut RenameWindow) {
    let patterns = &mut app.settings.rename_patterns;
    let list = ui.button("Saved patterns");
    let list = list.on_hover_text("Choose a saved pattern");
    let is_new = window.pattern.is_ok() && !patterns.contains(&window.text);
    let button = ui.add_enabled(is_new, Button::new("Save"));
    let button = button.on_hover_text("Keep this pattern in the list of saved ones");
    if button.clicked() {
        patterns.push(window.text.clone());
    }
    Popup::menu(&list)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if patterns.is_empty() {
                ui.label(weak("No pattern is saved."));
            }
            let mut removed = None;
            // So that the last of many can be reached in a small window too.
            let most = ui.ctx().content_rect().height() / 2.0;
            let list = ScrollArea::vertical().max_height(most);
            list.show(ui, |ui| {
                for (at, pattern) in patterns.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let cross = marks::button(
                            ui,
                            vec2(20.0, 20.0),
                            &format!("Remove {pattern}"),
                            false,
                            |painter, at, color| {
                                marks::cross(painter, at, 5.0, Stroke::new(1.4, color));
                            },
                        );
                        if cross.clicked() {
                            removed = Some(at);
                        }
                        let text = RichText::new(pattern).monospace();
                        if ui.selectable_label(*pattern == window.text, text).clicked() {
                            window.text.clone_from(pattern);
                            window.text_changed();
                            window.cursor = Some(pattern.chars().count());
                            ui.close();
                        }
                    });
                }
            });
            if let Some(at) = removed {
                patterns.remove(at);
            }
        });
}

fn title(variable: Variable) -> String {
    let title = variable.title();
    let (first, rest) = title.split_at(1);
    first.to_uppercase() + rest
}

/// The formats to offer for a variable, the usual one first.
fn formats(variable: Variable) -> &'static [&'static str] {
    match variable {
        Variable::Date => &DATE_FORMATS,
        Variable::Time => &TIME_FORMATS,
        Variable::Fraction => &["2", "1", "3"],
        _ => &[],
    }
}

/// A button for each variable, with what it gives for the first photo.
fn variables(ui: &mut Ui, window: &mut RenameWindow) {
    let samples = window.about.samples.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
        for (variable, sample) in samples {
            let title = title(variable);
            let mut shown = sample.unwrap_or_else(|| "–".to_owned());
            if shown.chars().count() > SAMPLE {
                shown = shown.chars().take(SAMPLE - 1).chain(['…']).collect();
            }
            let has_menu = variable == Variable::Counter || !formats(variable).is_empty();
            let text = WidgetText::from(&title).into_galley(ui, None, f32::MAX, TextStyle::Button);
            let room = text.size().x + if has_menu { 19.0 } else { 0.0 };
            let text = WidgetText::from(&shown).into_galley(ui, None, f32::MAX, TextStyle::Button);
            let room = room + text.size().x + 3.0 * ui.spacing().button_padding.x;
            if ui.available_size_before_wrap().x < room {
                ui.end_row();
            }
            let button = Button::new((title.as_str(), weak(shown))).wrap_mode(TextWrapMode::Extend);
            let button = ui.add(button);
            let tip = format!("Adds {{{}}} at the cursor", variable.key());
            if button.on_hover_text(tip).clicked() {
                insert(ui.ctx(), window, &format!("{{{}}}", variable.key()));
            }
            if has_menu {
                ui.add_space(-4.0);
                let what = match variable {
                    Variable::Counter => "Start and digits of the counter".to_owned(),
                    _ => format!("Format of the {}", variable.title()),
                };
                let size = vec2(18.0, 22.0);
                let button = marks::button(ui, size, &what, false, |painter, at, color| {
                    marks::chevron(painter, at, true, color);
                });
                Popup::menu(&button)
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| match variable {
                        Variable::Counter => counter(ui, window),
                        _ => format_menu(ui, window, variable),
                    });
            }
        }
    });
}

fn format_menu(ui: &mut Ui, window: &mut RenameWindow, variable: Variable) {
    for format in formats(variable) {
        let sample = window
            .about
            .sample(&format!("{{{}:{format}}}", variable.key()));
        let name = match variable {
            Variable::Fraction if *format == "1" => "1 digit".to_owned(),
            Variable::Fraction => format!("{format} digits"),
            _ => (*format).to_owned(),
        };
        let button = Button::new(name).shortcut_text(sample.unwrap_or_default());
        if ui.add(button).clicked() {
            use_format(ui.ctx(), window, variable, format);
            ui.close();
        }
    }
}

fn counter(ui: &mut Ui, window: &mut RenameWindow) {
    let (start, digits) = &mut window.counter;
    ui.horizontal(|ui| {
        let label = ui.label("Start at").id;
        ui.add(DragValue::new(start).range(0..=999_999))
            .labelled_by(label);
        let label = ui.label("Digits").id;
        ui.add(DragValue::new(digits).range(1..=8))
            .labelled_by(label);
    });
    // Before the menu around it goes to another entry.
    command::leave_arrows_to_text(ui.ctx());
    let format = format!("{start:0digits$}", digits = *digits);
    if ui.button(format!("Use {format}")).clicked() {
        use_format(ui.ctx(), window, Variable::Counter, &format);
        ui.close();
    }
}

/// Gives the variable another format where the pattern has it, or else adds it.
fn use_format(ctx: &Context, window: &mut RenameWindow, variable: Variable, format: &str) {
    let pattern = window.pattern.as_ref().ok();
    match pattern.and_then(|pattern| pattern.with_format(variable, format)) {
        Some(text) => {
            window.cursor = Some(text.chars().count());
            window.text = text;
            window.text_changed();
        }
        None => insert(ctx, window, &format!("{{{}:{format}}}", variable.key())),
    }
}

/// Puts `text` where the cursor is, in place of what is selected.
fn insert(ctx: &Context, window: &mut RenameWindow, text: &str) {
    let state = TextEditState::load(ctx, field_id());
    let range = state.and_then(|state| state.cursor.char_range());
    let length = window.text.chars().count();
    let (from, to) = range.map_or((length, length), |range| {
        let [a, b] = [range.primary, range.secondary].map(|it| usize::from(it.index).min(length));
        (a.min(b), a.max(b))
    });
    let letters = || window.text.chars();
    let new = letters()
        .take(from)
        .chain(text.chars())
        .chain(letters().skip(to));
    window.text = new.collect();
    window.cursor = Some(from + text.chars().count());
    window.text_changed();
}

/// Which clocks the times in the names and the order of the counter come from.
fn clocks(ui: &mut Ui, app: &mut CullerApp, window: &mut RenameWindow) {
    let is_timed = match &window.pattern {
        Ok(pattern) => pattern.uses(Variable::Date) || pattern.uses(Variable::Time),
        // While it is typed, the switch stays.
        Err(_) => true,
    };
    let About {
        cameras,
        corrections,
        ..
    } = &window.about;
    if corrections.is_empty() {
        let mut is_leaving = false;
        if *cameras > 1 {
            ui.horizontal(|ui| {
                let text = format!(
                    "They are from {cameras} cameras. If the clocks differ, correct that first."
                );
                ui.label(weak(text));
                if ui.button("Camera clocks…").clicked() {
                    app.open_clocks();
                    is_leaving = true;
                }
            });
        }
        if is_leaving {
            // The names can be others after that.
            window.choices_changed();
        }
        return;
    }
    let text = match &corrections[..] {
        [(camera, correction)] => clock_text(camera, *correction),
        all => {
            let all = all.iter().map(|(camera, it)| format!("{camera} by {it}"));
            format!(
                "Clocks are corrected: {}.",
                all.collect::<Vec<_>>().join(", ")
            )
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(text);
        // The counter follows the grid in any case.
        if is_timed {
            let name = "Use the camera's own time";
            if ui.checkbox(&mut window.uses_own_time, name).changed() {
                window.choices_changed();
            }
        }
    });
}

fn clock_text(camera: &str, correction: Correction) -> String {
    format!("The clock of the {camera} is corrected by {correction}.")
}

/// Every name of now and the one to be.
fn list(ui: &mut Ui, window: &RenameWindow, height: f32) {
    let names = window.names();
    let photos = &window.about.photos;
    let refused: Vec<usize>;
    let mut only = None;
    if let Some(names) = names.filter(|_| window.shows_only_problems) {
        only = match window.refusal() {
            Some(refusal) if names.problems.is_empty() => {
                let photos = names.from.iter().zip(0..);
                let refused_of = photos.filter(|(photo, _)| refusal.reason(photo).is_some());
                refused = refused_of.map(|(_, at)| at).collect();
                Some(&refused)
            }
            _ => Some(&names.problems),
        };
    }
    let only = only.filter(|only| !only.is_empty());
    let number = match (only, names) {
        (Some(only), _) => only.len(),
        (None, Some(names)) => names.photos.len(),
        (None, None) => photos.len(),
    };
    let top = ui.cursor().top();
    let frame = Frame::new().fill(theme::GRID).inner_margin(6);
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let columns = columns(ui, rect, names);
        for (text, column) in ["Now", "New name", ""].into_iter().zip(columns) {
            let at = column.left_center();
            ui.painter().text(
                at,
                Align2::LEFT_CENTER,
                text,
                theme::small(),
                theme::WEAK_TEXT,
            );
        }
        let used = ui.cursor().top() - top;
        let height = height - used - 6.0;
        ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show_rows(ui, ROW, number, |ui, rows| {
                for row in rows {
                    let at = only.map_or(row, |only| only[row]);
                    match names {
                        Some(names) => {
                            let from = name(&names.from[at].file);
                            let refused = window.refusal();
                            let refused = refused.and_then(|it| it.reason(&names.from[at]));
                            let state = state_of(window, &names.photos[at], refused);
                            draw_row(ui, columns, &from, &names.photos[at], &state);
                        }
                        None => old_name(ui, columns, &name(&photos[at].file)),
                    }
                }
            });
    });
}

/// The columns of the list, with a gap between them, beside the scroll bar. The
/// new names get the room they need, before the notes do.
fn columns(ui: &Ui, header: Rect, names: Option<&Names>) -> [Rect; 3] {
    let left = header.left() + 4.0;
    let right = header.right() - ui.spacing().scroll.allocated_width();
    let width = right - left;
    let [old, new] = COLUMNS.map(|part| part * width);
    let (old, new) = names.map_or((old, new), |names| {
        let [longest_old, longest_new] = &names.longest;
        let old = old.min(width_of(ui, longest_old) + COLUMN_GAP);
        let most = width - old - NOTE;
        (
            old,
            new.max(width_of(ui, longest_new) + COLUMN_GAP).min(most),
        )
    });
    let column = |from: f32, to: f32| Rect::from_x_y_ranges(from..=to, header.y_range());
    let (second, third) = (left + old, left + old + new);
    [
        column(left, second - COLUMN_GAP),
        column(second, third - COLUMN_GAP),
        column(third, right),
    ]
}

fn width_of(ui: &Ui, text: &str) -> f32 {
    let font = theme::body();
    // The glyphs are placed on whole pixels, which can add a little.
    let width = |letter| ui.fonts_mut(|fonts| fonts.glyph_width(&font, letter));
    text.chars().map(width).sum::<f32>().ceil() + 1.0
}

/// The same columns in another row.
fn in_row(columns: [Rect; 3], row: Rect) -> [Rect; 3] {
    columns.map(|column| Rect::from_x_y_ranges(column.x_range(), row.y_range()))
}

/// What a row says besides the names.
struct State {
    note: String,
    is_problem: bool,
    /// The names are for an earlier pattern.
    is_old: bool,
}

/// `refused` is why the library will not rename the photo.
fn state_of(window: &RenameWindow, photo: &RenamedPhoto, refused: Option<&str>) -> State {
    let joined = |parts: Vec<String>| parts.join(" ");
    let note = if window.about.unread.contains(&photo.id) {
        "Still being read…".to_owned()
    } else if !photo.problems.is_empty() {
        joined(photo.problems.iter().map(ToString::to_string).collect())
    } else if let Some(reason) = refused {
        reason.to_owned()
    } else if photo.notices.contains(&RenameNotice::Unchanged) {
        joined(photo.notices.iter().map(ToString::to_string).collect())
    } else {
        // The files that go along, by the ends of their names.
        let start = photo.name.as_deref().unwrap_or_default();
        let ends = photo.files.iter().skip(1);
        let ends = ends.map(|file| file.to.strip_prefix(start).unwrap_or(&file.to));
        let ends = ends.collect::<Vec<_>>().join(", ");
        let notices = photo.notices.iter().map(ToString::to_string);
        match (ends.is_empty(), photo.notices.is_empty()) {
            (true, _) => joined(notices.collect()),
            (false, true) => format!("with {ends}"),
            (false, false) => format!("with {ends}. {}", joined(notices.collect())),
        }
    };
    State {
        note,
        is_problem: !photo.problems.is_empty() || refused.is_some(),
        is_old: window.pattern.is_err(),
    }
}

fn old_name(ui: &mut Ui, columns: [Rect; 3], from: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    column(ui, in_row(columns, rect)[0], from, theme::WEAK_TEXT);
}

fn draw_row(ui: &mut Ui, columns: [Rect; 3], from: &str, photo: &RenamedPhoto, state: &State) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let to = photo.files.first().map_or("", |file| file.to.as_str());
    let note = &state.note;
    response.widget_info(|| {
        let text = match note.as_str() {
            "" => format!("{from} becomes {to}"),
            note => format!("{from} becomes {to}: {note}"),
        };
        WidgetInfo::labeled(Role::Label, true, text)
    });
    let [first, mut second, mut third] = in_row(columns, rect);
    // The longest name is not always the widest, and some are wider than their
    // column can be.
    let end = (second.left() + width_of(ui, to)).min(third.right() - SIGN - COLUMN_GAP);
    if end > second.right() {
        second.max.x = end;
        third.min.x = end + COLUMN_GAP;
    }
    let color = |usual| if state.is_old { theme::DIMMED } else { usual };
    column(ui, first, from, color(theme::WEAK_TEXT));
    column(ui, second, to, color(theme::TEXT));
    let mut note_color = theme::WEAK_TEXT;
    if state.is_problem {
        note_color = theme::WARNING;
        let at = third.left_center() + vec2(6.0, 0.0);
        marks::warning(ui.painter(), at, 5.0, color(note_color));
        third.min.x += SIGN;
    }
    let mut job = LayoutJob::simple_singleline(note.clone(), theme::body(), color(note_color));
    job.wrap = TextWrapping::truncate_at_width(third.width());
    let galley = ui.painter().layout_job(job);
    let at = pos2(third.left(), third.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, note_color);
    response.on_hover_ui(|ui| {
        for file in &photo.files {
            ui.label(format!("{} becomes {}", name(&file.from), file.to));
        }
        if photo.files.is_empty() {
            ui.label(from);
        }
        if state.is_problem || !photo.notices.is_empty() {
            ui.label(note);
        }
    });
}

fn column(ui: &Ui, rect: Rect, text: &str, color: Color32) {
    let font = theme::body();
    let text = marks::shorten(ui, text, &font, rect.width());
    let painter = ui.painter();
    painter.text(rect.left_center(), Align2::LEFT_CENTER, text, font, color);
}

/// What there is to say about all names, and the buttons.
fn end(ui: &mut Ui, window: &mut RenameWindow) -> Option<Decision> {
    summary(ui, window);
    let from_lightroom = window.lost_to_lightroom();
    match from_lightroom {
        0 => {
            let text = "Lightroom Classic loses track of photos renamed outside it. \
                        Rename before importing them there.";
            ui.add(Label::new(weak(text)).wrap());
        }
        1 => warning(
            ui,
            "1 of these photos has been in Lightroom. Renamed here, it will be missing in its \
             catalog and must be located. Better rename it in Lightroom.",
        ),
        many => warning(
            ui,
            &format!(
                "{} of these photos have been in Lightroom. Renamed here, they will be missing \
                 in its catalog and must be located one by one. Better rename them in Lightroom.",
                count(many)
            ),
        ),
    }
    let mut decision = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let text = match from_lightroom {
            0 => "Rename",
            _ => "Rename anyway",
        };
        let button = Button::new(RichText::new(text).strong());
        let is_ready = window.ready_names().is_some() && !window.is_waiting();
        if ui.add_enabled(is_ready, button).clicked() {
            decision = Some(Decision::Rename);
        }
        let rest = window.refusal().map_or(0, Refusal::rest);
        if rest > 0 {
            let button = ui.button(format!("Rename the other {}", count(rest)));
            if button.clicked() {
                decision = Some(Decision::RenameRest);
            }
        }
        if ui.button("Cancel").clicked() {
            decision = Some(Decision::Cancel);
        }
    });
    decision
}

/// One line, always there.
fn summary(ui: &mut Ui, window: &mut RenameWindow) {
    let unread = window.about.unread.len();
    let problems = window.names().map_or(0, |names| names.problems.len());
    let refused = window.refusal().map_or(0, Refusal::count);
    ui.horizontal(|ui| {
        ui.set_min_height(ROW);
        if let Some(refusal) = window.refusal() {
            let text = match (&refusal.problem, refused) {
                (Some(problem), _) => format!("Nothing was renamed: {problem}"),
                (None, 0) => "Nothing was renamed.".to_owned(),
                (None, 1) => "Nothing was renamed: 1 photo has a problem.".to_owned(),
                (None, many) => {
                    let photos = plural(many, "photo");
                    format!("Nothing was renamed: {photos} have a problem.")
                }
            };
            warning_sign(ui);
            ui.add(Label::new(RichText::new(text).color(theme::WARNING)).wrap());
        } else if let Stage::Saving(_) = window.stage {
            ui.label("Saving the ratings first…");
        } else if let Stage::Checking(_) = window.stage {
            ui.label("Checking the files…");
        } else if let Some(fault) = window.names().and_then(|names| names.fault.clone()) {
            warning_sign(ui);
            ui.add(Label::new(RichText::new(fault).color(theme::WARNING)).truncate());
        } else if window.pattern.is_err() {
            ui.label(weak("Nothing can be renamed with this pattern."));
        } else if unread > 0 {
            ui.label(format!("Still reading {}…", plural(unread, "photo")));
        } else if problems > 0 {
            let text = match problems {
                1 => "1 photo has a problem to solve first.".to_owned(),
                many => format!("{} have a problem to solve first.", plural(many, "photo")),
            };
            warning_sign(ui);
            ui.label(RichText::new(text).color(theme::WARNING));
            if let Some(missing) = window.names().and_then(|names| names.missing) {
                let key = missing.key();
                let tip = format!(
                    "{{{key}|none}} puts “none” where the {} is missing.",
                    missing.title()
                );
                ui.label(weak(tip));
            }
        } else if let Some(names) = window.names() {
            ui.add(Label::new(outcome(names)).wrap());
        }
        if problems > 0 || refused > 0 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut window.shows_only_problems, "Show only problems");
            });
        }
    });
}

/// What becomes of names that have no problem.
fn outcome(names: &Names) -> String {
    let new = names.photos.len() - names.unchanged;
    let mut text = match names.unchanged {
        _ if new == 0 => "All names stay as they are.".to_owned(),
        0 if new == 1 => "1 photo gets a new name.".to_owned(),
        0 => format!("{} get a new name.", plural(new, "photo")),
        unchanged => {
            let get = if new == 1 { "gets" } else { "get" };
            let stay = if unchanged == 1 {
                "stays as it is"
            } else {
                "stay as they are"
            };
            let (new, unchanged) = (plural(new, "photo"), count(unchanged));
            format!("{new} {get} a new name, {unchanged} {stay}.")
        }
    };
    if new > 0 && names.dated > 0 {
        let begin = match names.dated {
            1 => "1 name already begins".to_owned(),
            many => format!("{} names already begin", count(many)),
        };
        let original = title(Variable::Original);
        text += &format!(" {begin} with this date and time. “{original}” leaves that out.");
    }
    text
}
