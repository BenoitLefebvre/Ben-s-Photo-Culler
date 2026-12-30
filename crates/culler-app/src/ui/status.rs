//! The bar at the bottom, the problems above it, and the question on quitting.

use std::time::Instant;

use culler_core::Filter;
use eframe::egui::{
    self, Align, Frame, Id, Label, Layout, Modal, Panel, RichText, ScrollArea, Slider, TextStyle,
    Ui, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::quit::Quit;
use crate::settings::THUMBNAIL_SIZES;
use crate::theme;
use crate::tree::PRIVACY_HINT;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(summary(app)).color(theme::WEAK_TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let size = &mut app.settings.thumbnail_size;
            let slider = Slider::new(size, THUMBNAIL_SIZES).show_value(false);
            let slider = ui.add(slider).on_hover_text("Size of the thumbnails");
            slider.widget_info(|| {
                let size = f64::from(app.settings.thumbnail_size);
                egui::WidgetInfo::slider(true, size, "Size of the thumbnails")
            });
            ui.label(RichText::new("Size").color(theme::WEAK_TEXT));
            ui.add_space(8.0);
            ui.checkbox(&mut app.settings.auto_advance, "Auto-advance")
                .on_hover_text("Go on to the next photo after rating a single one");
        });
    });
}

fn summary(app: &CullerApp) -> String {
    let (done, total) = app.library.progress();
    if total == 0 {
        return String::new();
    }
    let photos = if app.filter == Filter::default() {
        plural(total, "photo")
    } else {
        let shown = count(app.selection.visible().len());
        format!("{shown} of {}", plural(total, "photo"))
    };
    let mut parts = vec![photos, format!("{} rated", count(app.summary.rated))];
    let selected = app.selection.ids().len();
    if selected > 0 {
        parts.push(format!("{} selected", count(selected)));
    }
    if done < total {
        parts.push(format!("loading {}", count(total - done)));
    }
    parts.join("  ·  ")
}

/// With commas between thousands.
pub fn count(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn plural(number: usize, noun: &str) -> String {
    let ending = if number == 1 { "" } else { "s" };
    format!("{} {noun}{ending}", count(number))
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
    // Without photos, the fault is in the middle of the window.
    if !app.library.photos().is_empty() {
        lines.extend(app.library.folder_fault().map(with_hint));
    }
    // `problem` is about the decoder too, and then the cause of this.
    if app.problem.is_none() {
        lines.extend(app.library.decoder_fault().map(str::to_owned));
    }
    let notice = app.library.notice();
    lines.extend(notice.map(str::to_owned));
    let lost = Lost::new(app);
    let has_lost = lost.count() > 0;
    if lines.is_empty() && !has_lost {
        return;
    }
    let can_dismiss = has_lost || notice.is_some();
    let mut is_dismissed = false;
    Panel::bottom("problems").frame(frame).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 18.0), egui::Sense::hover());
            marks::warning(ui.painter(), rect.center(), 6.5, theme::TEXT);
            let buttons = if can_dismiss { 88.0 } else { 0.0 };
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - buttons);
                for line in lines {
                    ui.add(Label::new(line).wrap());
                }
                lost.show(ui);
            });
            ui.vertical(|ui| {
                if can_dismiss {
                    let button = ui.button("Dismiss");
                    is_dismissed = button.clicked();
                    if has_lost {
                        button.on_hover_text("These ratings and labels were not saved");
                    }
                }
                if has_lost
                    && ui
                        .button("Copy list")
                        .on_hover_text("Copy all lines about ratings that were not saved")
                        .clicked()
                {
                    ui.copy_text(lost.text());
                }
            });
        });
    });
    if is_dismissed {
        app.library.dismiss_errors();
        app.unsaved.dismiss();
    }
}

/// The lines about ratings and labels that were not saved, now or at the end of
/// the last run. There can be thousands.
struct Lost<'a> {
    errors: &'a [String],
    heading: Option<&'static str>,
    note: &'a [String],
}

impl<'a> Lost<'a> {
    /// More lines than this scroll, and do not wrap.
    const SHOWN: usize = 5;

    fn new(app: &'a CullerApp) -> Self {
        let note = app.unsaved.lines();
        Self {
            errors: app.library.errors(),
            heading: note.map(|lines| match lines {
                [] => "Some ratings were not saved when the app was closed last time.",
                _ => "Some ratings were not saved when the app was closed last time:",
            }),
            note: note.unwrap_or_default(),
        }
    }

    fn count(&self) -> usize {
        self.errors.len() + usize::from(self.heading.is_some()) + self.note.len()
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        let errors = self.errors.iter().map(String::as_str);
        let note = self.note.iter().map(String::as_str);
        errors.chain(self.heading).chain(note)
    }

    fn text(&self) -> String {
        self.lines().collect::<Vec<_>>().join("\n")
    }

    fn show(&self, ui: &mut Ui) {
        let count = self.count();
        if count <= Self::SHOWN {
            for line in self.lines() {
                ui.add(Label::new(line).wrap());
            }
            return;
        }
        let row = ui.text_style_height(&TextStyle::Body);
        let height = (row + ui.spacing().item_spacing.y) * Self::SHOWN as f32;
        ScrollArea::both()
            .id_salt("lost")
            .min_scrolled_height(height)
            .max_height(height)
            .auto_shrink([false, true])
            .show_rows(ui, row, count, |ui, rows| {
                for line in self.lines().skip(rows.start).take(rows.len()) {
                    ui.add(Label::new(line).extend());
                }
            });
    }
}

pub fn quit_dialog(ui: &mut Ui, app: &mut CullerApp) {
    if !app.quit.is_open() {
        return;
    }
    let pending = app.library.pending_saves();
    let failed = app.library.errors().len();
    let frame = Frame::popup(ui.style()).inner_margin(18);
    let modal = Modal::new(Id::unique("quit")).frame(frame);
    modal.show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        let mut text = |title: &str, text: &str| {
            ui.heading(title);
            ui.add(Label::new(RichText::new(text).color(theme::WEAK_TEXT)).wrap());
            ui.add_space(8.0);
        };
        match app.quit {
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
                         If you quit now, they may be lost."
                    ),
                );
                ui.horizontal(|ui| {
                    if ui.button("Keep waiting").clicked() {
                        app.quit.request(pending, failed, Instant::now());
                    }
                    quit_buttons(ui, app);
                });
            }
            Quit::AskFailed => {
                text(
                    "Some ratings could not be saved",
                    "They are listed at the bottom of the window. If you quit, they are lost.",
                );
                ui.horizontal(|ui| quit_buttons(ui, app));
            }
            Quit::No | Quit::Now => {}
        }
    });
}

fn quit_buttons(ui: &mut Ui, app: &mut CullerApp) {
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
