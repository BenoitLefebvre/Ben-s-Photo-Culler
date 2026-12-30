//! The right panel. For now it only has its place in the window.

use eframe::egui::{self, Frame, Margin, RichText, Ui};

use crate::app::CullerApp;
use crate::theme;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    Frame::new()
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.label(RichText::new("Details").small().color(theme::WEAK_TEXT));
            let focused = app.selection.focused().and_then(|id| app.photo(id));
            let text = focused.map_or_else(
                || "No photo selected".to_owned(),
                |photo| crate::tree::name(&photo.primary),
            );
            ui.add(egui::Label::new(text).wrap());
        });
}
