//! The bar at the bottom, the problems above it, and the question on quitting.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Frame, Id, Label, Layout, Modal, Panel, RichText, ScrollArea, Stroke, TextStyle,
    Ui, vec2,
};

use super::{file_work, marks, views};
use crate::app::CullerApp;
use crate::library::{FileProgress, Look};
pub use crate::numbers::{count, plural};
use crate::quit::{Left, Quit};
use crate::theme;
use crate::tree::PRIVACY_HINT;
use crate::words::said;

/// What work on files and the controls need of the bar. The numbers get the rest,
/// but at least this part.
const FILES: f32 = 768.0;
/// The same where the controls have words.
const FILES_AND_WORDS: f32 = 928.0;
const FILES_LEAVE: f32 = 0.18;
/// The part of that for the controls.
const CONTROLS: f32 = 300.0;
const CONTROLS_AND_WORDS: f32 = 460.0;
const SEPARATOR: &str = "  ·  ";
/// How long news stay, in seconds.
const NEWS_TIME: f64 = 6.0;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    ui.horizontal(|ui| {
        let news = news(ui, app);
        let mut text = summary(app, false);
        if let Some(news) = &news {
            let rest = if text.is_empty() { "" } else { SEPARATOR };
            text = format!("{news}{rest}{text}");
        }
        let has_files = file_work::has_status(app);
        let mut tip = "Reviewed: rated, labeled or rejected. N goes to the next one that is not. \
                   It starts after the highlighted photo, also if Auto-advance has moved there."
            .to_owned();
        ui.scope(|ui| {
            let width = ui.available_width();
            let (files, controls) = match views::has_words(ui) {
                true => (FILES_AND_WORDS, CONTROLS_AND_WORDS),
                false => (FILES, CONTROLS),
            };
            ui.set_max_width(match has_files {
                true => (width - files).max(width * FILES_LEAVE),
                false => (width - controls).max(0.0),
            });
            let all = text.clone();
            let all = ui.painter().layout_no_wrap(all, theme::body(), theme::TEXT);
            // The end is cut off. What the next key is for must not be there.
            if all.size().x > ui.available_width() {
                tip = format!("{text}\n{tip}");
                text = match (news, app.selection.ids().len()) {
                    (None, _) => short_summary(ui, app),
                    (Some(news), 0) => news,
                    (Some(news), selected) => {
                        format!("{} selected{SEPARATOR}{news}", count(selected))
                    }
                };
            }
            let text = RichText::new(said(&text)).color(theme::WEAK_TEXT);
            ui.add(Label::new(text).truncate())
                .on_hover_text(said(&tip));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            views::size(ui, app);
            if views::has_words(ui) {
                ui.label(RichText::new("Size").color(theme::WEAK_TEXT));
                ui.add_space(8.0);
            }
            views::controls(ui, app);
            let is_on = &mut app.settings.auto_advance;
            let tip = "Go on to the next photo after rating a single one";
            views::check(ui, is_on, "Auto-advance", tip, views::advance);
            if has_files {
                ui.add_space(10.0);
                file_work::status(ui, app);
            }
        });
    });
}

fn news(ui: &Ui, app: &mut CullerApp) -> Option<String> {
    let news = app.news.as_mut()?;
    let now = ui.input(|input| input.time);
    let left = NEWS_TIME - (now - *news.since.get_or_insert(now));
    if left <= 0.0 {
        app.news = None;
        return None;
    }
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(left));
    Some(news.text.clone())
}

/// For little room: how many photos there are, are left and are selected, in few
/// words. If these numbers are too long for it, what the next key is for comes first.
fn short_summary(ui: &Ui, app: &CullerApp) -> String {
    let total = app.library.photos().len();
    let mut text = match app.filter.is_on() || app.search.is_on() {
        true => format!("{} of {}", count(app.stacks.photo_count()), count(total)),
        false => plural(total, "photo"),
    };
    let left = app.left_to_measure().max(app.undecided());
    if left > 0 {
        text += &format!(", {} left", count(left));
    }
    let selected = app.selection.ids();
    if selected.is_empty() {
        return text;
    }
    text += &format!(" · {}", count(selected.len()));
    let needed = format!("{text} sel…");
    let needed = ui
        .painter()
        .layout_no_wrap(needed, theme::body(), theme::TEXT);
    match needed.size().x <= ui.available_width() {
        true => text + " selected" + &app.left_out(&selected),
        false => summary(app, true),
    }
}

fn summary(app: &CullerApp, has_selection_first: bool) -> String {
    let (done, total) = app.library.progress();
    if total == 0 {
        return String::new();
    }
    let photos = if app.filter.is_on() || app.search.is_on() {
        let shown = count(app.stacks.photo_count());
        format!("{shown} of {}", plural(total, "photo"))
    } else {
        plural(total, "photo")
    };
    let left = match (app.left_to_measure(), app.undecided()) {
        (0, 0) => String::new(),
        (0, left) => format!(", {} left to read", count(left)),
        (left, _) => format!(", {} left to measure", count(left)),
    };
    let photos = photos + &left;
    let reviewed = count(app.summary.reviewed);
    let reviewed = format!("{reviewed} of {} reviewed", count(total));
    let mut parts = vec![photos, reviewed];
    let stacks = app.stacks.stack_count();
    if stacks > 0 {
        parts.push(plural(stacks, "stack"));
    }
    let selected = app.selection.ids();
    if !selected.is_empty() {
        let left_out = app.left_out(&selected);
        let place = if has_selection_first { 0 } else { parts.len() };
        parts.insert(
            place,
            format!("{} selected{left_out}", count(selected.len())),
        );
    }
    if done < total {
        parts.push(format!("loading {}", count(total - done)));
    }
    let developing = match app.look {
        Look::Original => 0,
        _ => app.library.developing(),
    };
    if developing > 0 {
        parts.push(format!("developing {}", count(developing)));
    }
    parts.join(SEPARATOR)
}

/// Adds what the user can do if macOS has refused access.
pub fn with_hint(fault: &str) -> String {
    let is_refused = ["Permission denied", "not permitted"]
        .iter()
        .any(|reason| fault.contains(reason));
    if is_refused {
        format!("{fault} {PRIVACY_HINT}")
    } else {
        fault.to_owned()
    }
}

/// Problems stay on screen until they are over or dismissed.
pub fn problems(ui: &mut Ui, app: &mut CullerApp, frame: Frame) {
    let mut lines = Vec::new();
    lines.extend(app.problem.clone());
    lines.extend(app.settings_problem().map(str::to_owned));
    // With nothing to show, the fault is in the middle of the window.
    if !(app.library.photos().is_empty() && app.tiles.is_empty()) {
        lines.extend(app.folder_fault().as_deref().map(with_hint));
    }
    // `problem` is about the decoder too, and then the cause of this.
    if app.problem.is_none() {
        lines.extend(app.library.decoder_fault().map(str::to_owned));
    }
    let notice = app.library.notice();
    let errors = app.library.errors();
    let leftover = app.library.leftover();
    let others: Vec<String>;
    let errors = match leftover {
        Some(_) => {
            others = app.other_errors().cloned().collect();
            &others[..]
        }
        None => errors,
    };
    let note = app.unsaved.lines();
    let missing = app.library.missing_ratings();
    let is_quiet = lines.is_empty() && notice.is_none() && leftover.is_none();
    if is_quiet && errors.is_empty() && note.is_none() && missing.is_empty() {
        return;
    }
    // The note keeps its height, so that it stays in place when the errors go.
    let error_rows = if note.is_some() { 3 } else { 5 };
    let note_rows = 3;
    // Each goes away on its own: they have nothing to do with each other.
    let mut closes_notice = false;
    let mut closes_errors = false;
    let mut closes_note = false;
    let mut closes_missing = false;
    let mut decision = None;
    let panel = Panel::bottom("problems").frame(frame).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 18.0), egui::Sense::hover());
            marks::warning(ui.painter(), rect.center(), 6.5, theme::TEXT);
            ui.vertical(|ui| {
                for line in lines {
                    ui.add(Label::new(line).wrap());
                }
                if let Some(notice) = notice {
                    let text = |ui: &mut Ui| {
                        ui.add(Label::new(notice).wrap());
                    };
                    beside(ui, "notice", text, |ui| {
                        closes_notice = is_clicked(&close_button(ui));
                    });
                }
                if let Some(leftover) = leftover {
                    let text = |ui: &mut Ui| file_work::leftover(ui, app, leftover);
                    beside(ui, "leftover", text, |ui| {
                        decision = file_work::leftover_buttons(ui, app, leftover);
                    });
                }
                if !missing.is_empty() {
                    let text = |ui: &mut Ui| {
                        let heading = "These ratings were given before the app was cut off. They \
                                       are saved once the missing folder or drive is there:";
                        ui.add(Label::new(heading).wrap());
                        list(ui, "missing", missing, note_rows);
                    };
                    beside(ui, "missing", text, |ui| {
                        let button = ui
                            .button("Forget ratings")
                            .on_hover_text("There is no other record of these ratings");
                        closes_missing = is_clicked(&button);
                        copy_button(ui, missing);
                    });
                }
                if !errors.is_empty() {
                    let text = |ui: &mut Ui| list(ui, "errors", errors, error_rows);
                    beside(ui, "errors", text, |ui| {
                        let tip = match app.library.unsaved().iter().any(|it| it.reason.is_some()) {
                            false => "Clear these messages",
                            true => "Clear these messages. The ratings stay unsaved.",
                        };
                        let button = ui.button("Dismiss").on_hover_text(tip);
                        closes_errors = is_clicked(&button);
                        copy_button(ui, errors);
                        file_work::names_button(ui, app);
                    });
                }
                if let Some(note) = note {
                    let text = |ui: &mut Ui| {
                        let end = if note.is_empty() { "." } else { ":" };
                        let heading =
                            "Some ratings were not saved, or are in another sidecar, since the app was \
                             closed last time";
                        ui.add(Label::new(format!("{heading}{end}")).wrap());
                        list(ui, "note", note, note_rows);
                    };
                    beside(ui, "note", text, |ui| {
                        if note.is_empty() {
                            closes_note = is_clicked(&ui.button("Dismiss"));
                        } else {
                            let button = ui
                                .button("Delete this list")
                                .on_hover_text("There is no other record of these ratings");
                            closes_note = is_clicked(&button);
                            copy_button(ui, note);
                        }
                    });
                }
            });
        });
    });
    keep_at_bottom(ui, panel.response.rect.height());
    if closes_notice {
        app.library.dismiss_notice();
    }
    if closes_errors {
        app.library.dismiss_errors();
        app.file_work.not_done.clear();
    }
    match decision {
        Some(file_work::Leftover::Repair) => app.repair_files(),
        Some(file_work::Leftover::Show) => app.show_leftover(),
        Some(file_work::Leftover::Dismiss) => app.library.forget_leftover(),
        None => {}
    }
    if closes_missing {
        app.library.forget_missing_ratings();
    }
    if closes_note {
        app.unsaved.dismiss();
    }
}

/// The panel is drawn with the height it had before. When that changes, its
/// content would be out of place for one frame, with another button under the
/// pointer. So that frame is laid out again.
fn keep_at_bottom(ui: &Ui, height: f32) {
    let id = Id::unique("height of the problems");
    let before: f32 =
        ui.data_mut(|data| std::mem::replace(data.get_temp_mut_or_default(id), height));
    if (before - height).abs() > 0.5 {
        ui.request_discard("the problems have another height");
    }
}

/// Shows `text`, with its `buttons` in a column on the right. Without its own
/// `name`, the next block would get the ids of one that goes away, and with them
/// a click that has begun there.
fn beside(ui: &mut Ui, name: &str, text: impl FnOnce(&mut Ui), buttons: impl FnOnce(&mut Ui)) {
    const BUTTONS: f32 = 116.0;
    ui.push_id(name, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - BUTTONS).max(0.0));
                text(ui);
            });
            ui.vertical(buttons);
        });
    });
}

/// Whether `button` was clicked, but not as the second click of a double-click:
/// the first may have moved it under the pointer.
pub fn is_clicked(button: &egui::Response) -> bool {
    button.clicked() && !button.double_clicked() && !button.triple_clicked()
}

fn close_button(ui: &mut Ui) -> egui::Response {
    let size = vec2(18.0, 18.0);
    marks::button(
        ui,
        size,
        "Close this message",
        false,
        |painter, center, color| {
            marks::cross(painter, center, 6.0, Stroke::new(1.5, color));
        },
    )
}

pub fn copy_button(ui: &mut Ui, lines: &[String]) {
    let button = ui.button("Copy list");
    if button
        .on_hover_text("Copy all lines of this list")
        .clicked()
    {
        ui.copy_text(lines.join("\n"));
    }
}

/// There can be thousands of lines. More than `rows` scroll, and do not wrap.
pub fn list(ui: &mut Ui, name: &str, lines: &[String], rows: usize) {
    if lines.len() <= rows {
        for line in lines {
            ui.add(Label::new(line).wrap());
        }
        return;
    }
    let row = ui.text_style_height(&TextStyle::Body);
    let height = (row + ui.spacing().item_spacing.y) * rows as f32;
    ScrollArea::both()
        .id_salt(name)
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, row, lines.len(), |ui, rows| {
            for line in &lines[rows] {
                let line = said(line);
                ui.add(Label::new(&line).extend()).on_hover_text(&line);
            }
        });
}

pub fn quit_dialog(ui: &mut Ui, app: &mut CullerApp) {
    if !app.quit.is_open() {
        return;
    }
    let pending = app.library.pending_saves();
    let files = app.library.file_progress();
    let frame = Frame::popup(ui.style()).inner_margin(18);
    let modal = Modal::new(Id::unique("quit")).frame(frame);
    modal.show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        let mut text = |title: &str, text: &str| {
            ui.heading(said(title));
            ui.add(Label::new(RichText::new(said(text)).color(theme::WEAK_TEXT)).wrap());
            ui.add_space(8.0);
        };
        match app.quit {
            Quit::AskFiles { .. } | Quit::Files { .. } => {
                text(
                    "Files are still being moved",
                    &files.as_ref().map(files_left).unwrap_or_default(),
                );
                let is_late = app.quit.is_late(Instant::now());
                if is_late {
                    ui.add(Label::new(LATE).wrap());
                    ui.add_space(8.0);
                }
                let is_asked = matches!(app.quit, Quit::AskFiles { .. });
                let is_stopping = files.is_some_and(|files| files.is_stopping);
                ui.horizontal(|ui| {
                    if !is_stopping && ui.button("Stop after this photo").clicked() {
                        app.library.stop_files();
                        app.quit.wait_for_files();
                    }
                    if is_asked && ui.button("Wait").clicked() {
                        app.quit.wait_for_files();
                    }
                    if is_late {
                        quit_buttons(ui, app);
                    } else if ui.button("Do not quit").clicked() {
                        app.quit = Quit::No;
                    }
                });
            }
            Quit::Saving { .. } => {
                let left = plural(pending, "photo");
                text(
                    "Saving ratings…",
                    &format!("{left} left. The app closes when this is done."),
                );
                if ui.button("Do not quit").clicked() {
                    app.quit = Quit::No;
                }
            }
            Quit::AskUnsaved { .. } => {
                let left = plural(pending, "photo");
                text(
                    "Not everything is saved yet",
                    &format!(
                        "Ratings or labels of {left} are still being saved. \
                         If you quit now, they may be lost.{}",
                        no_note(app)
                    ),
                );
                ui.horizontal(|ui| {
                    if ui.button("Keep waiting").clicked() {
                        let left = Left {
                            is_moving_files: false,
                            is_stopping: false,
                            pending,
                            errors: app.library.errors().len(),
                        };
                        app.quit.request(left, Instant::now());
                    }
                    quit_buttons(ui, app);
                });
            }
            Quit::AskFailed if app.library.unsaved().is_empty() => {
                text(
                    "Some files could not be moved",
                    "They are listed at the bottom of the window.",
                );
                ui.horizontal(|ui| quit_buttons(ui, app));
            }
            Quit::AskFailed => {
                text(
                    "Some ratings could not be saved",
                    &format!(
                        "They are listed at the bottom of the window. If you quit, they are lost.{}",
                        no_note(app)
                    ),
                );
                ui.horizontal(|ui| quit_buttons(ui, app));
            }
            Quit::No | Quit::Now => {}
        }
    });
}

/// What there is to say if the next start cannot list the ratings.
fn no_note(app: &CullerApp) -> String {
    let fault = app
        .note_fault
        .as_ref()
        .and_then(|fault| fault.get()?.as_ref());
    fault.map_or_else(String::new, |fault| {
        format!(" The app cannot list them at the next start either: {fault}.")
    })
}

/// Said when stopping takes too long.
const LATE: &str = "This takes long. Maybe a drive does not answer. If you quit now, the files of \
                    the photo that is being moved can be in two places, but none is lost. The app \
                    puts it right at the next start. It then also lists the ratings that it could \
                    not save.";

fn files_left(files: &FileProgress) -> String {
    let (done, all) = files.photos;
    let end = match (files.is_stopping, files.can_stop) {
        (false, true) => "The app closes when this is done.",
        (true, true) => "It stops after this photo, and the app closes.",
        (false, false) => {
            "These photos take over each other's names, so this can only stop after the last of \
             them. Then the app closes."
        }
        (true, false) => {
            "These photos take over each other's names, so it stops after the last of them, and \
             the app closes."
        }
    };
    format!(
        "{}: {} of {} done. {end}",
        files.text,
        count(done),
        count(all)
    )
}

pub(super) fn quit_buttons(ui: &mut Ui, app: &mut CullerApp) {
    if ui.button("Do not quit").clicked() {
        app.quit = Quit::No;
    }
    if ui.button("Quit anyway").clicked() {
        app.quit = Quit::Now;
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_commas() {
        for (number, text) in [
            (0, "0"),
            (999, "999"),
            (6447, "6,447"),
            (1234567, "1,234,567"),
        ] {
            assert_eq!(count(number), text);
        }
        assert_eq!(plural(1, "photo"), "1 photo");
        assert_eq!(plural(1000, "photo"), "1,000 photos");
    }

    #[cfg(target_os = "macos")] // the hint names its settings
    #[test]
    fn a_refused_folder_mentions_the_privacy_settings() {
        for code in [libc_code::EACCES, libc_code::EPERM] {
            let error = std::io::Error::from_raw_os_error(code);
            let text = with_hint(&format!("The folder “x” cannot be read: {error}."));
            assert!(text.contains("Privacy & Security"), "{text}");
        }
        assert_eq!(with_hint("It is gone."), "It is gone.");
    }

    mod libc_code {
        pub const EPERM: i32 = 1;
        pub const EACCES: i32 = 13;
    }
}
