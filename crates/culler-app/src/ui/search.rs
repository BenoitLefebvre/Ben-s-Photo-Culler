//! The field to search by name, what it found, and the menu to copy names.

use culler_core::PhotoId;
use eframe::egui::text::{CCursor, CCursorRange, LayoutJob};
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
    Align, Button, Color32, Context, Event, EventFilter, Frame, Id, Key, Label, Layout, Margin,
    OutputCommand, Painter, Panel, Popup, PopupCloseBehavior, Pos2, Response, RichText, ScrollArea,
    Stroke, TextBuffer, TextEdit, TextStyle, Ui, Vec2, vec2,
};

use super::status::{count, plural};
use super::{clocks, compare, marks, rename};
use crate::app::{CullerApp, Mode, NameSearch};
use crate::command;
use crate::theme;

/// Between the lines of a pasted list. The field has only one line, but a list
/// is read line by line.
const LINE_END: char = '\u{2028}';
/// More letters than the field has room for.
const LONGEST: usize = 200;
/// Rows of the list of names not found.
const ROWS: usize = 12;

/// The button in the toolbar.
pub fn button(ui: &mut Ui, app: &mut CullerApp) {
    let is_shown = app.search.is_open && app.mode == Mode::Grid;
    let name = match is_shown {
        true => "End the search by name",
        false => "Find photos by name (Cmd+F)",
    };
    let is_on = app.search.is_open;
    let button = marks::button(ui, vec2(26.0, 22.0), name, is_on, magnifier);
    if button.clicked() && !app.is_dismissing {
        match is_shown {
            true => app.end_search(),
            false => app.open_search(),
        }
    }
}

fn magnifier(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let lens = center - vec2(1.5, 1.5);
    painter.circle_stroke(lens, 4.3, stroke);
    let edge = Vec2::splat(4.3 * std::f32::consts::FRAC_1_SQRT_2);
    painter.line_segment([lens + edge, center + vec2(5.6, 5.6)], stroke);
}

/// The row below the toolbar. It is for the thumbnails only.
pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    if !app.search.is_open || app.mode != Mode::Grid {
        return;
    }
    let frame = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(8, 4));
    Panel::top("search").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() * 0.4).min(420.0);
            field(ui, app, width);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let size = vec2(22.0, 22.0);
                let end = marks::button(ui, size, "End the search", false, |painter, at, color| {
                    marks::cross(painter, at, 6.0, Stroke::new(1.4, color));
                });
                let is_ended = end.clicked() && !app.is_dismissing;
                let rest = Layout::left_to_right(Align::Center);
                ui.with_layout(rest, |ui| result(ui, app));
                if is_ended {
                    app.end_search();
                }
            });
        });
    });
}

fn field(ui: &mut Ui, app: &mut CullerApp, width: f32) {
    let id = Id::unique("search by name");
    if app.search.wants_keyboard && ui.input(|input| input.pointer.any_click()) {
        // The click on the button would take the keyboard away again.
        ui.ctx().request_repaint();
    } else if std::mem::take(&mut app.search.wants_keyboard) {
        // What was typed before is for the photos, what follows for the field.
        ui.input_mut(|input| command::drop_until_search(&mut input.events));
        ui.memory_mut(|memory| memory.request_focus(id));
        select_all(ui.ctx(), id, &app.search.text);
    }
    let has_keyboard = ui.memory(|memory| memory.has_focus(id));
    if has_keyboard {
        ui.input_mut(|input| input.events.iter_mut().for_each(keep_lines));
    }
    let NameSearch { text, line, .. } = &mut app.search;
    let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _: f32| {
        let job = match has_keyboard {
            true => line.whole(text.as_str()),
            false => start_of(text.as_str()),
        };
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let field = TextEdit::singleline(text)
        .id(id)
        .hint_text("Part of a name, or a list of names")
        .desired_width(width)
        .layouter(&mut layouter)
        // Else egui takes the keyboard away at Escape before the letters typed
        // just before it have arrived.
        .event_filter(EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            tab: false,
            escape: true,
        });
    let response = ui.add(field);
    ui.ctx()
        .accesskit_node_builder(id, |node| node.set_label("Search by name"));
    if response.changed() {
        app.search_changed();
    }
    if !has_keyboard {
        return;
    }
    ui.output_mut(|output| output.commands.iter_mut().for_each(give_lines));
    let is_pressed = |key| ui.input(|input| input.key_pressed(key));
    if is_pressed(Key::Escape) {
        response.surrender_focus();
        if app.search.text.is_empty() {
            app.end_search();
        }
    } else if is_pressed(Key::Enter) {
        app.go_to_found();
    }
}

/// The text of the field, laid out in one line. It is kept because a pasted list
/// can be long, and the field asks for it in every frame.
#[derive(Default)]
pub struct Line {
    text: String,
    job: LayoutJob,
}

impl Line {
    fn whole(&mut self, text: &str) -> LayoutJob {
        if self.text != text || self.job.sections.is_empty() {
            self.text = text.to_owned();
            self.job = layout(text.replace(LINE_END, ","));
        }
        self.job.clone()
    }
}

/// As much as there can be room for, while nobody types.
fn start_of(text: &str) -> LayoutJob {
    let mut letters = text.chars();
    let mut start: String = letters.by_ref().take(LONGEST).collect();
    if letters.next().is_some() {
        start.push('…');
    }
    layout(start.replace(LINE_END, ","))
}

fn layout(text: String) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text, theme::body(), theme::TEXT);
    job.keep_trailing_whitespace = true;
    job
}

fn select_all(ctx: &Context, id: Id, text: &str) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let all = CCursorRange::two(CCursor::default(), CCursor::new(text.chars().count()));
    state.cursor.set_char_range(Some(all));
    state.store(ctx, id);
}

/// Otherwise the field would put spaces between the lines of a pasted list.
fn keep_lines(event: &mut Event) {
    if let Event::Paste(text) = event
        && text.contains(['\n', '\r'])
    {
        let lines = text.split(['\n', '\r']).map(str::trim);
        let lines: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
        *text = lines.join(&format!("{LINE_END} "));
    }
}

/// Text copied out of the field gets back the lines it was pasted with.
fn give_lines(command: &mut OutputCommand) {
    if let OutputCommand::CopyText(text) = command {
        *text = text
            .replace(&format!("{LINE_END} "), "\n")
            .replace(LINE_END, "\n");
    }
}

/// How many photos were found, and what was not.
fn result(ui: &mut Ui, app: &CullerApp) {
    let Some(found) = &app.search.found else {
        return;
    };
    ui.spacing_mut().item_spacing.x = 12.0;
    let photos = plural(found.photos.len(), "photo");
    let text = match (found.photos.len(), app.search.hidden) {
        (0, _) => "No photos found".to_owned(),
        (_, 0) => format!("{photos} found"),
        (_, hidden) => format!("{photos} found, {} hidden by the filter", count(hidden)),
    };
    ui.label(RichText::new(text).color(theme::WEAK_TEXT));
    let missing = &found.missing;
    // A single text that finds nothing needs no list.
    if missing.is_empty() || (found.photos.is_empty() && missing.len() == 1) {
        return;
    }
    // More would not fit in any window.
    let first: Vec<_> = missing.iter().take(40).map(String::as_str).collect();
    let mut text = format!("{} not found: {}", count(missing.len()), first.join(", "));
    if first.len() < missing.len() {
        text.push('…');
    }
    let button = Button::new(RichText::new(text).color(theme::TEXT)).truncate();
    let button = ui.add(button).on_hover_text("Show them all");
    Popup::menu(&button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| list(ui, missing));
}

/// The names not found, one below the other.
fn list(ui: &mut Ui, names: &[String]) {
    ui.set_width(300.0);
    let row = ui.text_style_height(&TextStyle::Body);
    let height = (row + ui.spacing().item_spacing.y) * ROWS as f32;
    ScrollArea::vertical()
        .max_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, row, names.len(), |ui, rows| {
            for name in &names[rows] {
                ui.add(Label::new(name).truncate());
            }
        });
    ui.separator();
    if ui.button("Copy list").clicked() {
        ui.copy_text(names.join("\n"));
        ui.close();
    }
}

/// Whether no photo is shown because no name has the text. If some have it, it is
/// the filter that hides them.
pub fn finds_nothing(app: &CullerApp) -> bool {
    let found = app.search.found.as_ref();
    found.is_some_and(|found| found.photos.is_empty())
}

/// The menu of a photo on right click.
pub fn copy_menu(response: &Response, app: &mut CullerApp, id: PhotoId) {
    let asked = response.id.with("highlighted at the click");
    if response.secondary_clicked() {
        let photos = app.targets_of_click(id);
        let ctx = &response.ctx;
        ctx.data_mut(|data| data.insert_temp(asked, photos));
    }
    Popup::context_menu(response).show(|ui| {
        let photos = app.targets_of_click(id);
        let names = match photos.len() {
            1 => "Copy name".to_owned(),
            many => format!("Copy {} names", count(many)),
        };
        let without = match photos.len() {
            1 => "Copy name without extension".to_owned(),
            _ => format!("{names} without extensions"),
        };
        for (text, with_extensions) in [(names, true), (without, false)] {
            let is_usual = app.settings.copies_extensions == with_extensions;
            let mut button = Button::new(text);
            if is_usual {
                button = button.shortcut_text("Shift+Cmd+C");
            }
            if ui.add(button).clicked() {
                // For the next time with the keys.
                app.settings.copies_extensions = with_extensions;
                app.copy_names(&photos, with_extensions);
            }
        }
        ui.separator();
        let asked: Option<Vec<PhotoId>> = ui.data(|data| data.get_temp(asked));
        let photos = asked.unwrap_or(photos);
        compare::entry(ui, app, &photos);
        rename::entry(ui, app, &photos);
        clocks::same_moment(ui, app, &photos);
    });
}
