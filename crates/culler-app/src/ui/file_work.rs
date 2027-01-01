//! What there is to show about work on files, whatever it is: how far it is and
//! how it ended, in the status bar, and work that was cut off, above it.

use culler_core::files::Work;
use eframe::egui::{
    Align, Button, CornerRadius, Label, Layout, ProgressBar, RichText, ScrollArea, Stroke,
    TextStyle, Ui, vec2,
};

use super::marks;
use super::status::{self, count, plural};
use crate::app::CullerApp;
use crate::library::FileProgress;
use crate::theme;
use crate::words::said;

const BAR: f32 = 72.0;
/// More text about work that was cut off is scrolled.
const ROWS: f32 = 6.0;
/// "Undo" appears about where "Stop" was, so it takes no click for so many
/// seconds: it could be the second one of a double click.
const PAUSE: f64 = 0.6;

/// What the user has decided about work that was cut off.
pub enum Leftover {
    Repair,
    Show,
    Dismiss,
}

/// Whether the status bar needs room for this.
pub fn has_status(app: &CullerApp) -> bool {
    app.library.is_working_on_files() || app.file_work.ended().is_some()
}

/// In the status bar, from the right.
pub fn status(ui: &mut Ui, app: &mut CullerApp) {
    if let Some(progress) = app.library.file_progress() {
        going_on(ui, app, &progress);
    } else if let Some(text) = app.file_work.ended().map(str::to_owned) {
        ended(ui, app, &text);
    }
}

fn going_on(ui: &mut Ui, app: &mut CullerApp, progress: &FileProgress) {
    let (tip, now) = match progress.can_stop {
        true => ("Stop after the photos being worked on now", "Stopping…"),
        false => (
            "These photos take over each other's names, so it can only stop after the last of them",
            "Stops after the last…",
        ),
    };
    let text = if progress.is_stopping { now } else { "Stop" };
    let button = Button::new(said(text)).small();
    let button = ui.add_enabled(!progress.is_stopping, button);
    if button.on_hover_text(said(tip)).clicked() {
        app.library.stop_files();
    }
    let (done, all) = progress.photos;
    // A few large photos to another drive take long, each.
    let (copied, bytes) = progress.bytes;
    let part = |done: f32, all: f32| if all > 0.0 { done / all } else { 0.0 };
    let part = part(copied as f32, bytes as f32).max(part(done as f32, all as f32));
    let bar = ProgressBar::new(part)
        .desired_width(BAR)
        .desired_height(6.0)
        .corner_radius(CornerRadius::same(3))
        .fill(theme::ACCENT);
    ui.add(bar);
    let text = match progress.work {
        Work::Move | Work::CopyThenRemove | Work::Copy | Work::Trash => format!(
            "{} of {}, {}",
            count(done),
            count(all),
            amount(copied, bytes)
        ),
        _ => format!("{} of {}", count(done), count(all)),
    };
    ui.label(said(&text));
    text_beside(ui, &progress.text);
}

/// Such as `1.2 of 4.5 GB`.
fn amount(done: u64, all: u64) -> String {
    let (unit, size) = match all {
        ..1_000_000_000 => ("MB", 1e6),
        _ => ("GB", 1e9),
    };
    format!(
        "{:.1} of {:.1} {unit}",
        done as f64 / size,
        all as f64 / size
    )
}

fn ended(ui: &mut Ui, app: &mut CullerApp, text: &str) {
    let size = vec2(16.0, 16.0);
    let close = marks::button(ui, size, "Close", false, |painter, center, color| {
        marks::cross(painter, center, 5.0, Stroke::new(1.4, color));
    });
    if close.clicked() {
        app.file_work.close();
    }
    if app.can_undo_file_work() {
        let now = ui.input(|input| input.time);
        let left = PAUSE - (now - *app.file_work.shown_at.get_or_insert(now));
        if left > 0.0 {
            ui.ctx().request_repaint_after_secs(left as f32);
        }
        let button = ui.add_enabled(left <= 0.0, Button::new("Undo").small());
        // The second click of a double-click is no answer to a question.
        if status::is_clicked(&button.on_hover_text(said("Take this back (Cmd+Z)"))) {
            app.undo_file_work();
        }
    }
    text_beside(ui, text);
}

/// Takes what room is left.
fn text_beside(ui: &mut Ui, text: &str) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(Label::new(said(text)).truncate());
    });
}

/// The buttons beside that.
pub fn leftover_buttons(ui: &mut Ui, app: &CullerApp, lines: &[String]) -> Option<Leftover> {
    let mut decision = None;
    let mut tip = "Leave the files as they are. The note is put aside, not deleted.";
    if app.library.can_repair_files() {
        tip = "Leave the files as they are. The app cannot bring them together after that.";
        let is_repairing = app.library.is_repairing_files();
        let text = if is_repairing {
            "Repairing…"
        } else {
            "Repair"
        };
        let button = ui.add_enabled(!is_repairing, Button::new(text));
        let button = button.on_hover_text("Bring the files of each photo together again");
        if status::is_clicked(&button) {
            decision = Some(Leftover::Repair);
        }
    }
    let button = ui.button(said("Show in Finder"));
    if status::is_clicked(&button.on_hover_text("Show where the files are now")) {
        decision = Some(Leftover::Show);
    }
    let button = ui.button("Dismiss").on_hover_text(tip);
    if status::is_clicked(&button) {
        decision = Some(Leftover::Dismiss);
    }
    status::copy_button(ui, lines);
    decision
}

/// The text about work that was cut off and is not put right.
pub fn leftover(ui: &mut Ui, app: &CullerApp, lines: &[String]) {
    // Each names the places of several files, so that it needs a few rows.
    let height = ui.text_style_height(&TextStyle::Body) * ROWS;
    ScrollArea::vertical()
        .id_salt("lines")
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for line in lines {
                ui.add(Label::new(line).wrap());
            }
        });
    let mut text = "Dismissing this changes no file.".to_owned();
    if !app.library.can_repair_files()
        && let Some(folder) = app.library.note_folder()
    {
        text += &format!(" The note about it is kept in “{}”.", folder.display());
    }
    ui.add(Label::new(RichText::new(said(&text)).color(theme::WEAK_TEXT)).wrap());
}

/// Copies the names of all photos that the last work has not done: a line about
/// many photos has only the first ones.
pub fn names_button(ui: &mut Ui, app: &CullerApp) {
    let names = &app.file_work.not_done;
    if names.is_empty() {
        return;
    }
    let button = ui.button("Copy names");
    let tip = format!(
        "Copy the names of the {} that stayed",
        plural(names.len(), "photo")
    );
    if button.on_hover_text(tip).clicked() {
        ui.copy_text(names.join("\n"));
    }
}
